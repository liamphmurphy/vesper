import Foundation

// MARK: - flame

/// A profile as an icicle: where time or memory goes, frame by frame.
public struct ChatFlameSpec: ChatRichBlockSpec {
    /// One frame of the profile tree. After parsing, a frame's value is at least its children's sum.
    public struct Frame: Sendable, Equatable, Hashable {
        public var name: String
        public var value: Double
        public var children: [Frame]

        public init(name: String, value: Double, children: [Frame] = []) {
            self.name = name
            self.value = value
            self.children = children
        }
    }

    /// A frame flattened for drawing. Ids are preorder, so a frame's descendants are the ids
    /// `id + 1 ..< subtreeEnd`.
    public struct Node: Sendable, Equatable, Hashable {
        public var id: Int
        public var name: String
        public var value: Double
        /// What the frame spent itself: its value less its children's.
        public var selfValue: Double
        public var depth: Int
        /// Offset from the root's left edge, in value units.
        public var start: Double
        public var subtreeEnd: Int
        public var parent: Int?
    }

    /// Where a node sits in the chart: `x` and `width` as fractions of the chart's width.
    public struct Placement: Sendable, Equatable {
        public var id: Int
        public var depth: Int
        public var x: Double
        public var width: Double
    }

    /// A name's total self value across the tree.
    public struct SelfTime: Sendable, Equatable {
        public var name: String
        public var value: Double
    }

    public var title: String?
    public var unit: String?
    public var root: Frame
    public var nodes: [Node]

    public init(title: String? = nil, unit: String? = nil, root: Frame) {
        self.title = title
        self.unit = unit
        self.root = Self.normalized(root)
        self.nodes = Self.flatten(self.root)
    }

    public var maxDepth: Int { nodes.map(\.depth).max() ?? 0 }
    public var total: Double { root.value }

    /// Deep trees are cut here: deeper frames are never wide enough to read and would only cost
    /// time drawing.
    static let maxTreeDepth = 128

    // MARK: Parsing

    public static func parse(_ code: String) -> Result<ChatFlameSpec, ChatVisualizationError> {
        if !ChatRichBlockJSON.looksLikeJSON(code) { return parseFolded(code) }
        switch ChatRichBlockJSON.object(code, kind: .flame) {
        case .failure(let error): return .failure(error)
        case .success(let obj):
            let rootObj = obj["root"]?.objectVal ?? (obj["children"] != nil ? obj : nil)
            // Normalized first: a root that only has children takes its value from them.
            guard let rootObj, let root = frame(from: rootObj, depth: 0), normalized(root).value > 0 else {
                return .failure(ChatVisualizationError("A flame block needs a root frame with a name and a value."))
            }
            return .success(ChatFlameSpec(
                title: ChatRichBlockJSON.string(obj, "title"),
                unit: ChatRichBlockJSON.string(obj, "unit"),
                root: root
            ))
        }
    }

    private static func frame(from obj: [String: JSONValue], depth: Int) -> Frame? {
        let children = depth >= maxTreeDepth ? [] : ChatRichBlockJSON.objects(obj, "children").compactMap { frame(from: $0, depth: depth + 1) }
        let value = ChatRichBlockJSON.number(obj, "value", "total", "samples")
        guard value != nil || !children.isEmpty else { return nil }
        let name = ChatRichBlockJSON.string(obj, "name", "function", "frame") ?? "(unnamed)"
        return Frame(name: name, value: max(0, value ?? 0), children: children)
    }

    /// Folded stacks (`main;handler;parse 70`, Brendan Gregg's format) merged into one tree under
    /// an "all" root; a stack that appears twice adds up.
    private static func parseFolded(_ code: String) -> Result<ChatFlameSpec, ChatVisualizationError> {
        var names = ["all"]
        var values = [0.0]
        var children: [[Int]] = [[]]
        var childByName: [[String: Int]] = [[:]]
        for line in EngText.lines(code) {
            guard let m = line.wholeMatch(of: /\s*(.+?)\s+(\d+(?:\.\d+)?)\s*/), let count = Double(m.2), count > 0 else { continue }
            let stack = m.1.split(separator: ";").map(EngText.trimmed).filter { !$0.isEmpty }.prefix(maxTreeDepth)
            guard !stack.isEmpty else { continue }
            var node = 0
            values[0] += count
            for name in stack {
                if let next = childByName[node][name] {
                    node = next
                } else {
                    names.append(name)
                    values.append(0)
                    children.append([])
                    childByName.append([:])
                    let id = names.count - 1
                    children[node].append(id)
                    childByName[node][name] = id
                    node = id
                }
                values[node] += count
            }
        }
        guard values[0] > 0 else {
            return .failure(ChatVisualizationError("A flame block needs a root frame, or folded stacks like `main;handler 70`."))
        }
        func build(_ id: Int) -> Frame {
            Frame(name: names[id], value: values[id], children: children[id].map(build))
        }
        return .success(ChatFlameSpec(root: build(0)))
    }

    /// Raises every frame's value to at least the sum of its children's, bottom up.
    static func normalized(_ frame: Frame) -> Frame {
        let children = frame.children.map(normalized)
        let sum = children.reduce(0) { $0 + $1.value }
        return Frame(name: frame.name, value: max(frame.value, sum), children: children)
    }

    private static func flatten(_ root: Frame) -> [Node] {
        var nodes: [Node] = []
        func visit(_ frame: Frame, depth: Int, start: Double, parent: Int?) {
            let id = nodes.count
            let childSum = frame.children.reduce(0) { $0 + $1.value }
            nodes.append(Node(id: id, name: frame.name, value: frame.value, selfValue: max(0, frame.value - childSum), depth: depth, start: start, subtreeEnd: id + 1, parent: parent))
            var offset = start
            for child in frame.children {
                visit(child, depth: depth + 1, start: offset, parent: id)
                offset += child.value
            }
            nodes[id].subtreeEnd = nodes.count
        }
        visit(root, depth: 0, start: 0, parent: nil)
        return nodes
    }

    // MARK: Layout

    /// The node to zoom into, falling back to the root for an id that doesn't exist or is empty.
    public func zoomTarget(_ id: Int) -> Node {
        guard nodes.indices.contains(id), nodes[id].value > 0 else { return nodes[0] }
        return nodes[id]
    }

    /// Where each visible node sits when zoomed into `zoom`: its ancestors span the full width,
    /// its descendants scale to it, everything else is hidden. Nodes narrower than `minWidth`
    /// (a fraction of the chart) are left out so a big profile stays cheap to draw.
    public func placements(zoom: Int, minWidth: Double = 0) -> [Placement] {
        let z = zoomTarget(zoom)
        var out: [Placement] = []
        var ancestor = z.parent
        while let a = ancestor {
            out.append(Placement(id: a, depth: nodes[a].depth, x: 0, width: 1))
            ancestor = nodes[a].parent
        }
        for node in nodes[z.id ..< z.subtreeEnd] {
            let width = node.value / z.value
            guard width > 0, width >= minWidth else { continue }
            out.append(Placement(id: node.id, depth: node.depth, x: (node.start - z.start) / z.value, width: width))
        }
        return out
    }

    /// Root to the zoomed node, for the breadcrumb.
    public func breadcrumb(zoom: Int) -> [Node] {
        var path: [Node] = []
        var current: Int? = zoomTarget(zoom).id
        while let id = current {
            path.insert(nodes[id], at: 0)
            current = nodes[id].parent
        }
        return path
    }

    /// The names that spend the most themselves, summed across the tree.
    public func topSelfTime(limit: Int = 5) -> [SelfTime] {
        var totals: [String: Double] = [:]
        var order: [String] = []
        for node in nodes where node.selfValue > 0 {
            if totals[node.name] == nil { order.append(node.name) }
            totals[node.name, default: 0] += node.selfValue
        }
        return order
            .map { SelfTime(name: $0, value: totals[$0] ?? 0) }
            .sorted { $0.value > $1.value }
            .prefix(limit)
            .map { $0 }
    }

    /// "40 ms", "1,250 samples".
    public func formatValue(_ value: Double) -> String {
        let number = value.formatted(.number.precision(.fractionLength(0 ... 2)).locale(Locale(identifier: "en_US")))
        return unit.map { "\(number) \($0)" } ?? number
    }

    /// "33.3%" of the whole profile.
    public func percentText(_ value: Double) -> String {
        guard total > 0 else { return "0%" }
        let pct = value / total * 100
        return pct >= 10 || pct == 0 ? String(format: "%.0f%%", pct) : String(format: "%.1f%%", pct)
    }

    /// A palette slot from a hash of the name that's stable across launches (Swift's own
    /// `hashValue` is seeded per process), so a function keeps its color.
    public static func colorIndex(for name: String, count: Int) -> Int {
        guard count > 0 else { return 0 }
        var hash: UInt32 = 2_166_136_261
        for byte in name.utf8 {
            hash ^= UInt32(byte)
            hash = hash &* 16_777_619
        }
        return Int(hash % UInt32(count))
    }

    /// The name cut to `maxChars` with an ellipsis, nil when not even a few characters fit.
    public static func label(_ name: String, maxChars: Int) -> String? {
        guard maxChars >= 3 else { return nil }
        guard name.count > maxChars else { return name }
        return String(name.prefix(maxChars - 1)) + "…"
    }

    // MARK: Fallback

    public var markdownFallback: String {
        var out: [String] = []
        if let title { out.append("**\(title)**") }
        var tree: [String] = []
        func visit(_ frame: Frame, depth: Int) {
            guard depth < 12 else { return }
            tree.append(String(repeating: "  ", count: depth) + "- `\(frame.name)`: \(formatValue(frame.value)) (\(percentText(frame.value)))")
            for child in frame.children.sorted(by: { $0.value > $1.value }) { visit(child, depth: depth + 1) }
        }
        visit(root, depth: 0)
        out.append(tree.joined(separator: "\n"))
        let top = topSelfTime()
        if !top.isEmpty {
            out.append("Top self time: " + top.map { "`\($0.name)` \(formatValue($0.value))" }.joined(separator: ", "))
        }
        return out.joined(separator: "\n\n")
    }
}

// MARK: - logs

/// Log lines worth scanning by level.
public struct ChatLogsSpec: ChatRichBlockSpec {
    public enum Level: String, Sendable, Equatable, Hashable, CaseIterable, Comparable {
        case trace, debug, info, warn, error, fatal

        public static func < (a: Level, b: Level) -> Bool {
            allCases.firstIndex(of: a)! < allCases.firstIndex(of: b)!
        }

        /// The badge text.
        public var label: String { rawValue.uppercased() }

        /// A level from a word as logs write it (case-insensitive), nil for any other word.
        public static func from(_ word: some StringProtocol) -> Level? {
            switch word.lowercased() {
            case "trace", "trc": .trace
            case "debug", "dbg": .debug
            case "info", "inf", "information", "notice": .info
            case "warn", "warning", "wrn": .warn
            case "error", "err", "eror": .error
            case "fatal", "ftl", "panic", "critical", "crit", "emerg", "alert": .fatal
            default: nil
            }
        }

        /// pino/bunyan numeric levels.
        static func fromNumber(_ number: Double) -> Level? {
            switch number {
            case ..<15: .trace
            case ..<25: .debug
            case ..<35: .info
            case ..<45: .warn
            case ..<55: .error
            default: .fatal
            }
        }
    }

    public struct Line: Sendable, Equatable, Hashable {
        public var time: String?
        public var level: Level?
        public var source: String?
        /// The message, with any indented continuation lines (a stack trace) after a newline.
        public var message: String

        public init(time: String? = nil, level: Level? = nil, source: String? = nil, message: String) {
            self.time = time
            self.level = level
            self.source = source
            self.message = message
        }

        /// The key the level filter uses: the level's name, or `ChatLogsSpec.otherKey`.
        public var filterKey: String { level?.rawValue ?? ChatLogsSpec.otherKey }
    }

    public struct LevelCount: Sendable, Equatable, Hashable {
        /// nil for lines without a level.
        public var level: Level?
        public var count: Int
        public var key: String { level?.rawValue ?? ChatLogsSpec.otherKey }
        public var label: String { level?.label ?? "OTHER" }
    }

    /// The filter key for lines without a level.
    public static let otherKey = "other"

    public var title: String?
    public var lines: [Line]

    public init(title: String? = nil, lines: [Line]) {
        self.title = title
        self.lines = lines
    }

    /// Counts for the level chips, most severe first, only the levels that appear.
    public var levelCounts: [LevelCount] {
        var counts: [String: Int] = [:]
        for line in lines { counts[line.filterKey, default: 0] += 1 }
        var out = Level.allCases.reversed().compactMap { level in
            counts[level.rawValue].map { LevelCount(level: level, count: $0) }
        }
        if let other = counts[Self.otherKey] { out.append(LevelCount(level: nil, count: other)) }
        return out
    }

    /// The indices of the lines to show: not in a hidden level, and containing `query`
    /// (case-insensitive) in the message, source or time when it isn't blank.
    public func visibleIndices(hidden: Set<String>, query: String) -> [Int] {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines)
        return lines.indices.filter { i in
            let line = lines[i]
            guard !hidden.contains(line.filterKey) else { return false }
            guard !q.isEmpty else { return true }
            return line.message.localizedCaseInsensitiveContains(q)
                || (line.source?.localizedCaseInsensitiveContains(q) ?? false)
                || (line.time?.localizedCaseInsensitiveContains(q) ?? false)
        }
    }

    /// The lines back as text, for Copy.
    public func plainText(_ indices: [Int]) -> String {
        indices.map { i in
            let line = lines[i]
            return [line.time, line.level?.label, line.source.map { "[\($0)]" }, line.message]
                .compactMap { $0 }
                .joined(separator: " ")
        }.joined(separator: "\n")
    }

    // MARK: Parsing

    public static func parse(_ code: String) -> Result<ChatLogsSpec, ChatVisualizationError> {
        if !ChatRichBlockJSON.looksLikeJSON(code) || isJSONLines(code) { return parseRaw(code) }
        switch ChatRichBlockJSON.object(code, kind: .logs) {
        case .failure(let error): return .failure(error)
        case .success(let obj):
            // A single JSON log line is an object too, just without a lines list.
            if obj["lines"] == nil, obj["msg"] != nil || obj["message"] != nil { return parseRaw(code) }
            let lines = ChatRichBlockJSON.objects(obj, "lines").compactMap { l -> Line? in
                guard let message = l["message"]?.stringValue ?? l["msg"]?.stringValue,
                      !message.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                else { return nil }
                return Line(
                    time: ChatRichBlockJSON.string(l, "time", "ts", "timestamp"),
                    level: ChatRichBlockJSON.string(l, "level").flatMap { Level.from($0) },
                    source: ChatRichBlockJSON.string(l, "source", "logger"),
                    message: message.trimmingCharacters(in: .whitespacesAndNewlines)
                )
            }
            guard !lines.isEmpty else {
                return .failure(ChatVisualizationError("A logs block needs lines, each with a message."))
            }
            return .success(ChatLogsSpec(title: ChatRichBlockJSON.string(obj, "title"), lines: lines))
        }
    }

    /// JSON log lines (one object per line) start with `{` too; the block's own JSON has a
    /// `lines` list, a log line doesn't.
    private static func isJSONLines(_ code: String) -> Bool {
        let nonBlank = EngText.lines(code).filter { !EngText.isBlank($0) }
        guard nonBlank.count > 1, let first = nonBlank.first else { return false }
        let trimmed = EngText.trimmed(first)
        return trimmed.hasPrefix("{") && trimmed.hasSuffix("}") && !trimmed.contains("\"lines\"")
    }

    private static func parseRaw(_ code: String) -> Result<ChatLogsSpec, ChatVisualizationError> {
        var lines: [Line] = []
        for raw in EngText.lines(code) where !EngText.isBlank(raw) {
            if EngText.indent(raw) > 0, !lines.isEmpty {
                lines[lines.count - 1].message += "\n" + raw.trimmingCharacters(in: .newlines)
                continue
            }
            lines.append(parseLine(EngText.trimmed(raw)))
        }
        guard !lines.isEmpty else {
            return .failure(ChatVisualizationError("A logs block needs at least one line."))
        }
        return .success(ChatLogsSpec(lines: lines))
    }

    /// One log line: a JSON object, logfmt pairs, or text with a leading timestamp and a level
    /// word among its first tokens.
    static func parseLine(_ text: String) -> Line {
        if text.hasPrefix("{"), let line = jsonLine(text) { return line }
        if text.firstMatch(of: /(?:^|\s)(?:level|lvl|msg)=/) != nil { return logfmtLine(text) }
        return textLine(text)
    }

    private static func jsonLine(_ text: String) -> Line? {
        guard let data = text.data(using: .utf8),
              case .object(let obj)? = try? JSONDecoder().decode(JSONValue.self, from: data)
        else { return nil }
        let messageKeys = ["msg", "message", "@m", "event"]
        let timeKeys = ["time", "ts", "timestamp", "@timestamp", "@t", "t"]
        let levelKeys = ["level", "lvl", "severity", "@l", "loglevel"]
        let sourceKeys = ["source", "logger", "component", "caller", "name", "module"]
        let level: Level? = levelKeys.lazy.compactMap { key -> Level? in
            guard let value = obj[key] else { return nil }
            if let s = value.stringValue { return Level.from(s) }
            return value.doubleVal.flatMap { Level.fromNumber($0) }
        }.first
        let time = timeKeys.lazy.compactMap { key -> String? in
            guard let value = obj[key] else { return nil }
            if let s = value.trimmedString { return s }
            return value.doubleVal.map { $0.formatted(.number.grouping(.never).locale(Locale(identifier: "en_US"))) }
        }.first
        let source = sourceKeys.lazy.compactMap { obj[$0]?.trimmedString }.first
        var message = messageKeys.lazy.compactMap { obj[$0]?.trimmedString }.first ?? ""
        // Fields beyond the usual ones carry the detail (err, id, path): keep them on the line.
        let known = Set(messageKeys + timeKeys + levelKeys + sourceKeys)
        let extras = obj.keys.sorted().filter { !known.contains($0) }.compactMap { key -> String? in
            guard let value = obj[key] else { return nil }
            return "\(key)=\(compact(value))"
        }
        if !extras.isEmpty { message += (message.isEmpty ? "" : " ") + extras.joined(separator: " ") }
        return Line(time: time, level: level, source: source, message: message.isEmpty ? text : message)
    }

    private static func compact(_ value: JSONValue) -> String {
        switch value {
        case .string(let s): return s.contains(" ") ? "\"\(s)\"" : s
        case .int(let n): return String(n)
        case .double(let d): return String(d)
        case .bool(let b): return b ? "true" : "false"
        case .null: return "null"
        default:
            guard let data = try? JSONEncoder().encode(value) else { return "" }
            return String(decoding: data, as: UTF8.self)
        }
    }

    /// `time=… level=warn msg="slow turn" turn=41`.
    private static func logfmtLine(_ text: String) -> Line {
        var pairs: [(String, String)] = []
        var loose: [String] = []
        var i = text.startIndex
        while i < text.endIndex {
            while i < text.endIndex, text[i] == " " { i = text.index(after: i) }
            guard i < text.endIndex else { break }
            let tokenStart = i
            while i < text.endIndex, text[i] != " ", text[i] != "=" { i = text.index(after: i) }
            guard i < text.endIndex, text[i] == "=" else {
                loose.append(String(text[tokenStart ..< i]))
                continue
            }
            let key = String(text[tokenStart ..< i])
            i = text.index(after: i)
            var value = ""
            if i < text.endIndex, text[i] == "\"" {
                i = text.index(after: i)
                while i < text.endIndex, text[i] != "\"" {
                    if text[i] == "\\", text.index(after: i) < text.endIndex { i = text.index(after: i) }
                    value.append(text[i])
                    i = text.index(after: i)
                }
                if i < text.endIndex { i = text.index(after: i) }
            } else {
                while i < text.endIndex, text[i] != " " {
                    value.append(text[i])
                    i = text.index(after: i)
                }
            }
            pairs.append((key, value))
        }
        func take(_ keys: [String]) -> String? {
            guard let index = pairs.firstIndex(where: { keys.contains($0.0) }) else { return nil }
            let value = pairs.remove(at: index).1
            return value.isEmpty ? nil : value
        }
        let level = take(["level", "lvl", "severity"]).flatMap { Level.from($0) }
        let time = take(["time", "ts", "timestamp", "t"])
        let source = take(["source", "logger", "component", "caller", "module"])
        let msg = take(["msg", "message"])
        let rest = pairs.map { "\($0.0)=\($0.1.contains(" ") ? "\"\($0.1)\"" : $0.1)" }
        let message = ([msg].compactMap { $0 } + loose + rest).joined(separator: " ")
        return Line(time: time, level: level, source: source, message: message.isEmpty ? text : message)
    }

    /// `2026-12-01T12:00:01Z [ERROR] [api] message`, `12:00:01.120 WARN runner: slow`, `ERROR: x`.
    private static func textLine(_ text: String) -> Line {
        var rest = Substring(text)
        var time: String?
        if let m = rest.prefixMatch(of: /\[?(\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}(?::\d{2}(?:[.,]\d+)?)?(?:Z|[+-]\d{2}:?\d{2})?|\d{4}\/\d{2}\/\d{2} \d{2}:\d{2}:\d{2}(?:\.\d+)?|\d{2}:\d{2}:\d{2}(?:[.,]\d+)?)\]?(?=\s|$)/) {
            time = String(m.1)
            rest = rest[m.range.upperBound...].drop(while: \.isWhitespace)
        }
        var level: Level?
        // The level is a whole word among the first few tokens, bracketed or not. It's cut from
        // the message only when it reads as a label (first, bracketed or in capitals), so
        // "connection error occurred" keeps its words. Tokens split on any whitespace (zap
        // separates with tabs), and a token's label ends at its first colon, so Python's default
        // `WARNING:root:message` reads too.
        let tokens = rest.split(maxSplits: 4, omittingEmptySubsequences: true, whereSeparator: \.isWhitespace).prefix(4)
        for (position, token) in tokens.enumerated() {
            let label = token.prefix { $0 != ":" }
            let word = label.trimmingCharacters(in: CharacterSet(charactersIn: "[]()<>|,"))
            guard let found = Level.from(word) else { continue }
            level = found
            if position == 0 || token.hasPrefix("[") || word == word.uppercased() {
                let after = rest[label.endIndex...].drop { $0 == ":" || $0.isWhitespace }
                rest = (rest[..<token.startIndex] + after)[...]
            }
            break
        }
        var source: String?
        if let m = rest.prefixMatch(of: /\[([^\]\s]+)\]\s*/) {
            source = String(m.1)
            rest = rest[m.range.upperBound...]
        }
        let message = EngText.trimmed(rest)
        return Line(time: time, level: level, source: source, message: message.isEmpty ? text : message)
    }

    // MARK: Fallback

    public var markdownFallback: String {
        var out: [String] = []
        if let title { out.append("**\(title)**") }
        out.append(levelCounts.map { "\($0.count) \($0.label.lowercased())" }.joined(separator: " · "))
        out.append(EngText.fenced(plainText(Array(lines.indices)), info: "text"))
        return out.joined(separator: "\n\n")
    }
}

// MARK: - code-tour

/// A piece of code explained one step at a time.
public struct ChatCodeTourSpec: ChatRichBlockSpec {
    public struct Step: Sendable, Equatable, Hashable {
        /// The highlighted lines, numbered as shown (from `startLine`).
        public var lines: ClosedRange<Int>
        /// Markdown.
        public var note: String

        public init(lines: ClosedRange<Int>, note: String) {
            self.lines = lines
            self.note = note
        }

        /// "line 30" or "lines 27–29".
        public var rangeText: String {
            lines.count == 1 ? "line \(lines.lowerBound)" : "lines \(lines.lowerBound)–\(lines.upperBound)"
        }
    }

    public var title: String?
    public var file: String?
    public var language: String?
    public var code: String
    public var startLine: Int
    public var steps: [Step]

    public init(title: String? = nil, file: String? = nil, language: String? = nil, code: String, startLine: Int = 1, steps: [Step]) {
        self.title = title
        self.file = file
        self.language = language
        self.code = code
        self.startLine = startLine
        self.steps = steps
    }

    public var codeLines: [String] { EngText.lines(code) }
    public var lineCount: Int { codeLines.count }
    public var endLine: Int { startLine + lineCount - 1 }

    /// "Step 2 of 3 · lines 27–29".
    public func stepCaption(_ index: Int) -> String {
        guard steps.indices.contains(index) else { return "" }
        return "Step \(index + 1) of \(steps.count) · \(steps[index].rangeText)"
    }

    // MARK: Parsing

    public static func parse(_ code: String) -> Result<ChatCodeTourSpec, ChatVisualizationError> {
        switch ChatRichBlockJSON.object(code, kind: .codeTour) {
        case .failure(let error): return .failure(error)
        case .success(let obj):
            guard let raw = obj["code"]?.stringValue, !raw.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
                return .failure(ChatVisualizationError("A code-tour block needs code."))
            }
            var body = raw.replacingOccurrences(of: "\r\n", with: "\n")
            while body.hasSuffix("\n") { body.removeLast() }
            let startLine = EngText.clamped(ChatRichBlockJSON.int(obj, "startLine", "start") ?? 1)
            let endLine = startLine + EngText.lines(body).count - 1
            let rawSteps = ChatRichBlockJSON.objects(obj, "steps")
            guard !rawSteps.isEmpty else {
                return .failure(ChatVisualizationError("A code-tour block needs steps, each with lines and a note."))
            }
            let steps = rawSteps.compactMap { s -> Step? in
                guard let note = ChatRichBlockJSON.string(s, "note", "text"),
                      let range = s["lines"].flatMap(lineRange) ?? s["line"].flatMap(lineRange),
                      range.upperBound >= startLine, range.lowerBound <= endLine
                else { return nil }
                return Step(lines: max(range.lowerBound, startLine) ... min(range.upperBound, endLine), note: note)
            }
            guard !steps.isEmpty else {
                return .failure(ChatVisualizationError("None of the code-tour steps point at lines \(startLine)–\(endLine) of the code."))
            }
            return .success(ChatCodeTourSpec(
                title: ChatRichBlockJSON.string(obj, "title"),
                file: ChatRichBlockJSON.string(obj, "file", "path"),
                language: ChatRichBlockJSON.string(obj, "language", "lang"),
                code: body,
                startLine: startLine,
                steps: steps
            ))
        }
    }

    /// `30`, `"30"`, `"25-26"` (any dash), `[27, 29]` or `[30]`; a reversed range is turned round.
    static func lineRange(_ value: JSONValue) -> ClosedRange<Int>? {
        func range(_ a: Int, _ b: Int) -> ClosedRange<Int> { min(a, b) ... max(a, b) }
        switch value {
        case .int(let n): return n ... n
        case .double(let d) where d.rounded() == d && abs(d) < 1e9: return Int(d) ... Int(d)
        case .string(let s):
            let t = s.trimmingCharacters(in: .whitespaces)
            if let n = Int(t) { return n ... n }
            guard let m = t.wholeMatch(of: /(\d+)\s*(?:-|–|—|\.\.|:)\s*(\d+)/), let a = Int(m.1), let b = Int(m.2) else { return nil }
            return range(a, b)
        case .array(let items):
            let numbers = items.compactMap { item -> Int? in
                if case .int(let n) = item { return n }
                if case .double(let d) = item, d.rounded() == d, abs(d) < 1e9 { return Int(d) }
                if case .string(let s) = item { return Int(s.trimmingCharacters(in: .whitespaces)) }
                return nil
            }
            guard let first = numbers.first else { return nil }
            return range(first, numbers.count > 1 ? numbers[1] : first)
        default: return nil
        }
    }

    // MARK: Fallback

    public var markdownFallback: String {
        var out: [String] = []
        if let title { out.append("**\(title)**") }
        let header = [file.map { "`\($0)`" }, language].compactMap { $0 }
        if !header.isEmpty { out.append(header.joined(separator: " · ")) }
        // Numbered so the steps' line references read without the card.
        let numbered = codeLines.enumerated().map { "\(String(format: "%4d", startLine + $0.offset))  \($0.element)" }
        out.append(EngText.fenced(numbered.joined(separator: "\n"), info: "text"))
        out.append(steps.enumerated().map { i, step in
            "\(i + 1). **\(step.rangeText.prefix(1).uppercased() + step.rangeText.dropFirst())**: \(step.note)"
        }.joined(separator: "\n"))
        return out.joined(separator: "\n\n")
    }
}
