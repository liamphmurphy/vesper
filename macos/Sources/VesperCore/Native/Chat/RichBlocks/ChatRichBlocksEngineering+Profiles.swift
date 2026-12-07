import Foundation
import VesperClient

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

    // MARK: Parsing

    public static func parse(_ code: String) -> Result<ChatFlameSpec, ChatVisualizationError> {
        // The parser cuts trees 128 frames deep; `init` raises each frame to its children's sum.
        RustRichBlock.parse({ try parseRbFlame(source: code) }) { (r: RbFlame) in
            ChatFlameSpec(title: r.title, unit: r.unit, root: frame(r.root))
        }
    }

    private static func frame(_ f: RbFlameFrame) -> Frame {
        Frame(name: f.name, value: f.value, children: f.children.map(frame))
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

        init(_ level: RbLogLevel) {
            switch level {
            case .trace: self = .trace
            case .debug: self = .debug
            case .info: self = .info
            case .warn: self = .warn
            case .error: self = .error
            case .fatal: self = .fatal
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
        RustRichBlock.parse({ try parseRbLogs(source: code) }) { (r: RbLogs) in
            ChatLogsSpec(title: r.title, lines: r.lines.map { l in
                Line(time: l.time, level: l.level.map { Level($0) }, source: l.source, message: l.message)
            })
        }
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
        RustRichBlock.parse({ try parseRbCodeTour(source: code) }) { (r: RbCodeTour) in
            ChatCodeTourSpec(
                title: r.title,
                file: r.file,
                language: r.language,
                code: r.code,
                startLine: Int(r.startLine),
                steps: r.steps.map { Step(lines: Int($0.firstLine) ... Int($0.lastLine), note: $0.note) }
            )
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
