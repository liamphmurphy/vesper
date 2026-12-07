import Foundation
import VesperClient

// MARK: - Interactive Data Table (LAZYAGENTS-328)

public typealias ChatDataColumnType = RbDataTableColumnType
public typealias ChatDataColumn = RbDataTableColumn

extension RbDataTableColumn: Identifiable {
    public var id: String { key }
    public var type: ChatDataColumnType { columnType }

    public init(key: String, label: String, type: ChatDataColumnType = .text, currencySymbol: String = "$") {
        self.init(key: key, label: label, columnType: type, currencySymbol: currencySymbol)
    }
}

public typealias ChatDataCellValue = RbDataTableCellValue

extension RbDataTableCellValue {
    public var sortNumber: Double? {
        switch self {
        case .number(let n): return n
        case .text(let s):
            let cleaned = s.replacingOccurrences(of: "$", with: "")
                .replacingOccurrences(of: "%", with: "")
                .replacingOccurrences(of: ",", with: "")
                .trimmingCharacters(in: .whitespaces)
            return Double(cleaned)
        case .bool(let b): return b ? 1 : 0
        case .empty: return nil
        }
    }

    public var rawText: String {
        switch self {
        case .text(let s): s
        case .number(let d): ChatChartSpec.compactNumber(d)
        case .bool(let b): b ? "Yes" : "No"
        case .empty: ""
        }
    }

    public func formatted(for column: ChatDataColumn) -> String {
        switch self {
        case .empty:
            return "—"
        case .bool(let b):
            return b ? "Yes" : "No"
        case .number(let n):
            switch column.columnType {
            case .currency:
                let absStr = String(format: "%.2f", abs(n))
                return n < 0 ? "-\(column.currencySymbol)\(absStr)" : "\(column.currencySymbol)\(absStr)"
            case .percent:
                let pct = abs(n) <= 1.0 && n != 0 && abs(n) < 1.0 ? n * 100 : n
                return "\(ChatChartSpec.compactNumber(pct))%"
            case .duration:
                if abs(n) >= 60_000 { return String(format: "%.1fm", n / 60_000) }
                if abs(n) >= 1_000 { return String(format: "%.2fs", n / 1_000) }
                return "\(Int(n.rounded()))ms"
            default:
                return ChatChartSpec.compactNumber(n)
            }
        case .text(let s):
            return s.isEmpty ? "—" : s
        }
    }
}

public struct ChatDataTableSpec: Sendable, Equatable, Hashable {
    public var title: String?
    public var subtitle: String?
    public var columns: [ChatDataColumn]
    public var rows: [[String: ChatDataCellValue]]

    public init(title: String? = nil, subtitle: String? = nil, columns: [ChatDataColumn], rows: [[String: ChatDataCellValue]]) {
        self.title = title
        self.subtitle = subtitle
        self.columns = columns
        self.rows = rows
    }

    public static func isDataTableFence(_ info: String?) -> Bool {
        let w = ChatFenceParsers.firstWord(of: info)
        return w == "datatable" || w == "data-table"
    }

    public func filteredAndSorted(query: String, sortKey: String?, ascending: Bool) -> [[String: ChatDataCellValue]] {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        var out = rows
        if !q.isEmpty {
            out = out.filter { row in
                columns.contains { col in
                    let val = row[col.key] ?? .empty
                    return val.formatted(for: col).lowercased().contains(q)
                        || val.rawText.lowercased().contains(q)
                }
            }
        }
        if let sortKey, let col = columns.first(where: { $0.key == sortKey }) {
            out.sort { a, b in
                let va = a[col.key] ?? .empty
                let vb = b[col.key] ?? .empty
                let cmp: Bool
                if let na = va.sortNumber, let nb = vb.sortNumber {
                    cmp = na < nb
                } else {
                    cmp = va.formatted(for: col).localizedCaseInsensitiveCompare(vb.formatted(for: col)) == .orderedAscending
                }
                return ascending ? cmp : !cmp
            }
        }
        return out
    }

    public func csvText() -> String {
        func escape(_ cell: String) -> String {
            if cell.contains(",") || cell.contains("\"") || cell.contains("\n") {
                return "\"\(cell.replacingOccurrences(of: "\"", with: "\"\""))\""
            }
            return cell
        }
        let header = columns.map { escape($0.label) }.joined(separator: ",")
        let body = rows.map { row in
            columns.map { col in
                escape((row[col.key] ?? .empty).formatted(for: col))
            }.joined(separator: ",")
        }
        return ([header] + body).joined(separator: "\n")
    }

    /// Parsed by the Rust core (`rich_blocks/data/datatable.rs`).
    public static func parse(_ code: String) -> Result<ChatDataTableSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbDataTable(source: code) }) { table in
            ChatDataTableSpec(
                title: table.title,
                subtitle: table.subtitle,
                columns: table.columns,
                rows: table.rows.map { row in
                    Dictionary(row.cells.map { ($0.key, $0.value) }, uniquingKeysWith: { _, last in last })
                }
            )
        }
    }
}

// MARK: - Tabbed Code Group (LAZYAGENTS-329)

public struct ChatCodeTab: Sendable, Equatable, Hashable, Identifiable {
    public var id: Int
    public var label: String
    public var language: String?
    public var code: String
    /// 1-based highlighted line numbers.
    public var highlightedLines: Set<Int>

    public init(id: Int, label: String, language: String? = nil, code: String, highlightedLines: Set<Int> = []) {
        self.id = id
        self.label = label
        self.language = language
        self.code = code
        self.highlightedLines = highlightedLines
    }
}

public struct ChatCodeGroupSpec: Sendable, Equatable, Hashable {
    public var title: String?
    public var tabs: [ChatCodeTab]

    public init(title: String? = nil, tabs: [ChatCodeTab]) {
        self.title = title
        self.tabs = tabs
    }

    public static func isCodeGroupFence(_ info: String?) -> Bool {
        ChatFenceParsers.firstWord(of: info) == "code-group"
    }

    /// Parsed by the Rust core (`rich_blocks/data/code_group.rs`).
    public static func parse(_ code: String) -> Result<ChatCodeGroupSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbCodeGroup(source: code) }) { group in
            ChatCodeGroupSpec(
                title: group.title,
                tabs: group.tabs.map { tab in
                    ChatCodeTab(
                        id: Int(tab.id),
                        label: tab.label,
                        language: tab.language,
                        code: tab.code,
                        highlightedLines: Set(tab.highlightedLines.map(Int.init))
                    )
                }
            )
        }
    }

    public static func parseLineRanges(_ raw: JSONValue?) -> Set<Int> {
        guard let arr = raw?.arrayVal else { return [] }
        var out: Set<Int> = []
        for entry in arr {
            if case .int(let n) = entry, n > 0 {
                out.insert(n)
            } else if let str = entry.trimmedString {
                let parts = str.split(separator: "-")
                if parts.count == 2, let lo = Int(parts[0]), let hi = Int(parts[1]), lo > 0, hi >= lo, hi - lo <= 200 {
                    for line in lo...hi { out.insert(line) }
                } else if let single = Int(str), single > 0 {
                    out.insert(single)
                }
            }
        }
        return out
    }
}

// MARK: - Structured Key-Value Spec Card (LAZYAGENTS-330)

public struct ChatKVItem: Sendable, Equatable, Hashable, Identifiable {
    public var id: Int
    public var key: String
    public var value: String
    public var tone: String?
    public var mono: Bool
    public var section: String?

    public init(id: Int, key: String, value: String, tone: String? = nil, mono: Bool = false, section: String? = nil) {
        self.id = id
        self.key = key
        self.value = value
        self.tone = tone
        self.mono = mono
        self.section = section
    }
}

public struct ChatKVSpec: Sendable, Equatable, Hashable {
    public var title: String?
    public var subtitle: String?
    public var items: [ChatKVItem]

    public init(title: String? = nil, subtitle: String? = nil, items: [ChatKVItem]) {
        self.title = title
        self.subtitle = subtitle
        self.items = items
    }

    public static func isKVFence(_ info: String?) -> Bool {
        ChatFenceParsers.firstWord(of: info) == "kv"
    }

    /// Parsed by the Rust core (`rich_blocks/data/kv.rs`).
    public static func parse(_ code: String) -> Result<ChatKVSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbKv(source: code) }) { kv in
            ChatKVSpec(
                title: kv.title,
                subtitle: kv.subtitle,
                items: kv.items.map { item in
                    ChatKVItem(
                        id: Int(item.id),
                        key: item.key,
                        value: item.value,
                        tone: item.tone,
                        mono: item.mono,
                        section: item.section
                    )
                }
            )
        }
    }
}

// MARK: - Collapsible JSON Tree & HTTP Card (LAZYAGENTS-331)

public typealias ChatJSONKind = RbJsonTreeKind

public struct ChatJSONTreeNode: Sendable, Equatable, Hashable, Identifiable {
    public var id: String { path }
    public var path: String
    public var key: String?
    public var kind: ChatJSONKind
    public var scalarDisplay: String?
    public var children: [ChatJSONTreeNode]

    public init(path: String, key: String?, kind: ChatJSONKind, scalarDisplay: String? = nil, children: [ChatJSONTreeNode] = []) {
        self.path = path
        self.key = key
        self.kind = kind
        self.scalarDisplay = scalarDisplay
        self.children = children
    }

    public var isContainer: Bool { kind == .object || kind == .array }

    public var summaryBadge: String {
        switch kind {
        case .object: "{\(children.count)}"
        case .array: "[\(children.count)]"
        default: scalarDisplay ?? ""
        }
    }

    public func matches(query: String) -> Bool {
        if query.isEmpty { return true }
        if let k = key, k.lowercased().contains(query) { return true }
        if let s = scalarDisplay, s.lowercased().contains(query) { return true }
        if path.lowercased().contains(query) { return true }
        return children.contains { $0.matches(query: query) }
    }

    public static func build(from value: JSONValue, key: String? = nil, path: String = "$") -> ChatJSONTreeNode {
        switch value {
        case .object(let dict):
            let kids = dict.keys.sorted().map { k in
                build(from: dict[k] ?? .null, key: k, path: "\(path).\(k)")
            }
            return ChatJSONTreeNode(path: path, key: key, kind: .object, children: kids)
        case .array(let arr):
            let kids = arr.enumerated().map { idx, el in
                build(from: el, key: "[\(idx)]", path: "\(path)[\(idx)]")
            }
            return ChatJSONTreeNode(path: path, key: key, kind: .array, children: kids)
        case .string(let s):
            return ChatJSONTreeNode(path: path, key: key, kind: .string, scalarDisplay: "\"\(s)\"")
        case .int(let i):
            return ChatJSONTreeNode(path: path, key: key, kind: .number, scalarDisplay: String(i))
        case .double(let d):
            return ChatJSONTreeNode(path: path, key: key, kind: .number, scalarDisplay: ChatChartSpec.compactNumber(d))
        case .bool(let b):
            return ChatJSONTreeNode(path: path, key: key, kind: .bool, scalarDisplay: b ? "true" : "false")
        case .null:
            return ChatJSONTreeNode(path: path, key: key, kind: .null, scalarDisplay: "null")
        }
    }

    /// Rebuilds the recursive tree from a post-order Rust arena (`RbJsonTree`).
    static func from(arena: RbJsonTree) -> ChatJSONTreeNode {
        var built: [ChatJSONTreeNode] = []
        built.reserveCapacity(arena.nodes.count)
        for node in arena.nodes {
            built.append(ChatJSONTreeNode(
                path: node.path,
                key: node.key,
                kind: node.kind,
                scalarDisplay: node.scalarDisplay,
                children: node.children.map { built[Int($0)] }
            ))
        }
        return built[Int(arena.root)]
    }
}

public struct ChatJSONTreeSpec: Sendable, Equatable, Hashable {
    public var title: String?
    public var root: ChatJSONTreeNode
    public var rawSource: String

    public init(title: String? = nil, root: ChatJSONTreeNode, rawSource: String) {
        self.title = title
        self.root = root
        self.rawSource = rawSource
    }

    public static func isJSONTreeFence(_ info: String?) -> Bool {
        ChatFenceParsers.firstWord(of: info) == "json-tree"
    }

    /// Parsed by the Rust core (`rich_blocks/data/json_tree.rs`).
    public static func parse(_ code: String, info: String? = nil) -> Result<ChatJSONTreeSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbJsonTree(source: code, info: info) }) { spec in
            ChatJSONTreeSpec(
                title: spec.title,
                root: ChatJSONTreeNode.from(arena: spec.tree),
                rawSource: spec.rawSource
            )
        }
    }
}

public typealias ChatHTTPHeader = RbHttpHeader

extension RbHttpHeader: Identifiable {
    public var id: String { "\(name):\(value)" }
}

public struct ChatHTTPSpec: Sendable, Equatable, Hashable {
    public var title: String?
    public var method: String
    public var url: String
    public var status: Int?
    public var durationMs: Int?
    public var sizeBytes: Int?
    public var headers: [ChatHTTPHeader]
    public var jsonBody: ChatJSONTreeNode?
    public var textBody: String?

    public init(
        title: String? = nil,
        method: String,
        url: String,
        status: Int? = nil,
        durationMs: Int? = nil,
        sizeBytes: Int? = nil,
        headers: [ChatHTTPHeader] = [],
        jsonBody: ChatJSONTreeNode? = nil,
        textBody: String? = nil
    ) {
        self.title = title
        self.method = method
        self.url = url
        self.status = status
        self.durationMs = durationMs
        self.sizeBytes = sizeBytes
        self.headers = headers
        self.jsonBody = jsonBody
        self.textBody = textBody
    }

    public static func isHTTPFence(_ info: String?) -> Bool {
        ChatFenceParsers.firstWord(of: info) == "http"
    }

    /// Parsed by the Rust core (`rich_blocks/data/http.rs`).
    public static func parse(_ code: String) -> Result<ChatHTTPSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbHttp(source: code) }) { http in
            ChatHTTPSpec(
                title: http.title,
                method: http.method,
                url: http.url,
                status: http.status.map(Int.init),
                durationMs: http.durationMs.map(Int.init),
                sizeBytes: http.sizeBytes.map(Int.init),
                headers: http.headers,
                jsonBody: http.jsonBody.map { ChatJSONTreeNode.from(arena: $0) },
                textBody: http.textBody
            )
        }
    }
}

// MARK: - Tabs & Collapsible Details Blocks (LAZYAGENTS-332)

public struct ChatMarkdownTab: Sendable, Equatable, Hashable, Identifiable {
    public var id: Int
    public var label: String
    public var body: String

    public init(id: Int, label: String, body: String) {
        self.id = id
        self.label = label
        self.body = body
    }
}

public struct ChatTabsSpec: Sendable, Equatable, Hashable {
    public var title: String?
    public var tabs: [ChatMarkdownTab]

    public init(title: String? = nil, tabs: [ChatMarkdownTab]) {
        self.title = title
        self.tabs = tabs
    }

    public static func isTabsFence(_ info: String?) -> Bool {
        ChatFenceParsers.firstWord(of: info) == "tabs"
    }

    /// Parsed by the Rust core (`rich_blocks/data/tabs.rs`).
    public static func parse(_ code: String) -> Result<ChatTabsSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbTabs(source: code) }) { spec in
            ChatTabsSpec(
                title: spec.title,
                tabs: spec.tabs.map { ChatMarkdownTab(id: Int($0.id), label: $0.label, body: $0.body) }
            )
        }
    }
}

public typealias ChatDetailsSpec = RbDetailsSpec

extension RbDetailsSpec {
    public init(summary: String, body: String) {
        self.init(summary: summary, body: body, defaultOpen: false)
    }

    public static func isDetailsFence(_ info: String?) -> Bool {
        ChatFenceParsers.firstWord(of: info) == "details"
    }

    /// Parsed by the Rust core (`rich_blocks/data/details.rs`).
    public static func parse(_ code: String, info: String? = nil) -> Result<ChatDetailsSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbDetails(source: code, info: info) }, map: { $0 })
    }
}
