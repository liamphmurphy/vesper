import Foundation
import VesperClient

// MARK: - flame

/// A profile as an icicle: where time or memory goes, frame by frame, laid out by the Rust core
/// (`engineering::flame_chart`): normalized, flattened to preorder nodes, placed per zoom.
public typealias ChatFlameSpec = RbFlameChart

extension RbFlameChart: ChatRichBlockSpec {
    /// One frame of the profile tree. After parsing, a frame's value is at least its children's sum.
    public typealias Frame = RbFlameFrame
    /// A frame flattened for drawing; a frame's descendants are the ids `id + 1 ..< subtreeEnd`.
    public typealias Node = RbFlameNode
    /// Where a node sits in the chart: `x` and `width` as fractions of the chart's width.
    public typealias Placement = RbFlamePlacement
    /// A name's total self value across the tree.
    public typealias SelfTime = RbFlameSelfTime

    public static func parse(_ code: String) -> Result<ChatFlameSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbFlame(source: code) }) { rbFlameChart(flame: $0) }
    }

    /// The node to zoom into, falling back to the root for an id that doesn't exist or is empty.
    public func zoomTarget(_ id: Int) -> Node {
        rbFlameZoomTarget(chart: self, id: Int64(id))
    }

    /// Where each visible node sits when zoomed into `zoom`; nodes narrower than `minWidth` are
    /// left out.
    public func placements(zoom: Int, minWidth: Double = 0) -> [Placement] {
        rbFlamePlacements(chart: self, zoom: Int64(zoom), minWidth: minWidth)
    }

    /// Root to the zoomed node, for the breadcrumb.
    public func breadcrumb(zoom: Int) -> [Node] {
        rbFlameBreadcrumb(chart: self, zoom: Int64(zoom))
    }

    /// The names that spend the most themselves, summed across the tree.
    public func topSelfTime(limit: Int = 5) -> [SelfTime] {
        rbFlameTopSelfTime(chart: self, limit: Int64(limit))
    }

    /// "40 ms", "1,250 samples".
    public func formatValue(_ value: Double) -> String {
        rbFlameFormatValue(unit: unit, value: value)
    }

    /// "33.3%" of the whole profile.
    public func percentText(_ value: Double) -> String {
        rbFlamePercentText(total: total, value: value)
    }

    /// A palette slot from a hash of the name that's stable across launches.
    public static func colorIndex(for name: String, count: Int) -> Int {
        Int(rbFlameColorIndex(name: name, count: Int64(count)))
    }

    /// The name cut to `maxChars` with an ellipsis, nil when not even a few characters fit.
    public static func label(_ name: String, maxChars: Int) -> String? {
        rbFlameLabel(name: name, maxChars: Int64(maxChars))
    }

    public var markdownFallback: String { rbFlameMarkdownFallback(chart: self) }
}

// MARK: - logs

/// Log lines worth scanning by level.
public typealias ChatLogsSpec = RbLogs

extension RbLogLevel: CaseIterable, Comparable {
    public static let allCases: [RbLogLevel] = [.trace, .debug, .info, .warn, .error, .fatal]

    public var rawValue: String {
        switch self {
        case .trace: "trace"
        case .debug: "debug"
        case .info: "info"
        case .warn: "warn"
        case .error: "error"
        case .fatal: "fatal"
        }
    }

    public static func < (a: RbLogLevel, b: RbLogLevel) -> Bool {
        allCases.firstIndex(of: a)! < allCases.firstIndex(of: b)!
    }

    /// The badge text.
    public var label: String { rbLogLevelLabel(level: self) }
}

extension RbLogLine {
    /// The key the level filter uses: the level's name, or `ChatLogsSpec.otherKey`.
    public var filterKey: String { rbLogLineFilterKey(line: self) }
}

extension RbLogs: ChatRichBlockSpec {
    public typealias Level = RbLogLevel
    public typealias Line = RbLogLine
    /// One level chip: the level (nil for lines without one), its count, filter key and label.
    public typealias LevelCount = RbLogLevelCount

    /// The filter key for lines without a level.
    public static let otherKey = "other"

    /// Counts for the level chips, most severe first, only the levels that appear.
    public var levelCounts: [LevelCount] { rbLogsLevelCounts(spec: self) }

    /// The indices of the lines to show: not in a hidden level, and containing `query`
    /// (case-insensitive) in the message, source or time when it isn't blank.
    public func visibleIndices(hidden: Set<String>, query: String) -> [Int] {
        rbLogsVisibleIndices(spec: self, hidden: Array(hidden), query: query).map(Int.init)
    }

    /// The lines back as text, for Copy.
    public func plainText(_ indices: [Int]) -> String {
        rbLogsPlainText(spec: self, indices: indices.map(Int64.init))
    }

    public static func parse(_ code: String) -> Result<ChatLogsSpec, ChatVisualizationError> {
        RustRichBlock.parse { try parseRbLogs(source: code) }
    }

    public var markdownFallback: String { rbLogsMarkdownFallback(spec: self) }
}

// MARK: - code-tour

extension RbCodeTourStep {
    /// The highlighted lines, numbered as shown (from `startLine`).
    public var lines: ClosedRange<Int> { Int(firstLine) ... Int(lastLine) }

    /// "line 30" or "lines 27–29".
    public var rangeText: String { rbCodeTourStepRangeText(step: self) }
}

/// A piece of code explained one step at a time.
public typealias ChatCodeTourSpec = RbCodeTour

extension RbCodeTour: ChatRichBlockSpec {
    public typealias Step = RbCodeTourStep

    public var codeLines: [String] { rbTextLines(text: code) }
    public var lineCount: Int { codeLines.count }
    public var endLine: Int { Int(startLine) + lineCount - 1 }

    /// "Step 2 of 3 · lines 27–29".
    public func stepCaption(_ index: Int) -> String {
        rbCodeTourStepCaption(spec: self, index: Int64(index))
    }

    public static func parse(_ code: String) -> Result<ChatCodeTourSpec, ChatVisualizationError> {
        RustRichBlock.parse { try parseRbCodeTour(source: code) }
    }

    public var markdownFallback: String { rbCodeTourMarkdownFallback(spec: self) }
}
