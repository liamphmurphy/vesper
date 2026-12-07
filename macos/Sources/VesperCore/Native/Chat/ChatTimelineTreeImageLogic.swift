import Foundation
import VesperClient

// MARK: - Timeline & Waterfall Block (LAZYAGENTS-320)

public enum ChatTimelineAxisMode: String, Sendable, Equatable, Hashable {
    case date
    case numeric
}

public struct ChatTimelineItem: Sendable, Equatable, Hashable, Identifiable {
    public var id: Int
    public var label: String
    public var lane: String
    /// Start value (epoch seconds for `.date`, raw numeric unit for `.numeric`).
    public var start: Double
    /// End value; `nil` for point events.
    public var end: Double?
    public var annotation: String?
    public var tone: String?

    public var isPoint: Bool { end == nil || (end ?? start) <= start }

    public init(
        id: Int,
        label: String,
        lane: String,
        start: Double,
        end: Double? = nil,
        annotation: String? = nil,
        tone: String? = nil
    ) {
        self.id = id
        self.label = label
        self.lane = lane
        self.start = start
        self.end = end
        self.annotation = annotation
        self.tone = tone
    }
}

public struct ChatTimelineTick: Sendable, Equatable, Hashable {
    public var fraction: Double
    public var label: String

    public init(fraction: Double, label: String) {
        self.fraction = fraction
        self.label = label
    }
}

public struct ChatTimelineSpec: Sendable, Equatable, Hashable {
    public var title: String?
    public var subtitle: String?
    public var mode: ChatTimelineAxisMode
    public var unit: String
    public var lanes: [String]
    public var items: [ChatTimelineItem]
    public var minValue: Double
    public var maxValue: Double

    public init(
        title: String? = nil,
        subtitle: String? = nil,
        mode: ChatTimelineAxisMode,
        unit: String,
        lanes: [String],
        items: [ChatTimelineItem],
        minValue: Double,
        maxValue: Double
    ) {
        self.title = title
        self.subtitle = subtitle
        self.mode = mode
        self.unit = unit
        self.lanes = lanes
        self.items = items
        self.minValue = minValue
        self.maxValue = maxValue
    }

    public static func isTimelineFence(_ info: String?) -> Bool {
        let w = ChatFenceParsers.firstWord(of: info)
        return w == "timeline" || w == "waterfall"
    }

    /// Parsed by the Rust core (`rich_blocks/comparisons/timeline.rs`).
    public static func parse(_ code: String) -> Result<ChatTimelineSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbTimeline(source: code) }, map: { spec in
            ChatTimelineSpec(
                title: spec.title,
                subtitle: spec.subtitle,
                mode: spec.mode == .date ? .date : .numeric,
                unit: spec.unit,
                lanes: spec.lanes,
                items: spec.items.map {
                    ChatTimelineItem(
                        id: Int($0.id),
                        label: $0.label,
                        lane: $0.lane,
                        start: $0.start,
                        end: $0.end,
                        annotation: $0.annotation,
                        tone: $0.tone
                    )
                },
                minValue: spec.minValue,
                maxValue: spec.maxValue
            )
        })
    }

    /// Generates evenly spaced adaptive ticks formatted from milliseconds/seconds to years.
    public func axisTicks(count: Int = 5) -> [ChatTimelineTick] {
        let steps = max(2, count)
        let span = max(maxValue - minValue, 1e-9)
        return (0..<steps).map { i in
            let f = Double(i) / Double(steps - 1)
            let v = minValue + f * span
            return ChatTimelineTick(fraction: f, label: formatTick(v, span: span))
        }
    }

    public func fraction(for value: Double) -> Double {
        let span = max(maxValue - minValue, 1e-9)
        return max(0, min(1, (value - minValue) / span))
    }

    public func formatTick(_ value: Double, span: Double) -> String {
        if mode == .numeric {
            let u = unit.lowercased()
            if u == "ms" {
                if span >= 120_000 {
                    return String(format: "%.1fm", value / 60_000)
                }
                if span >= 2_000 {
                    return String(format: "%.1fs", value / 1_000)
                }
                return "\(Int(value.rounded()))ms"
            }
            if u == "s" || u == "sec" {
                if span >= 7200 { return String(format: "%.1fh", value / 3600) }
                if span >= 120 { return String(format: "%.1fm", value / 60) }
                return String(format: "%.1fs", value)
            }
            return ChatChartSpec.withUnit(ChatChartSpec.compactNumber(value), unit: unit)
        }

        let date = Date(timeIntervalSince1970: value)
        let fmt = DateFormatter()
        fmt.locale = Locale(identifier: "en_US_POSIX")
        fmt.timeZone = TimeZone(secondsFromGMT: 0)
        if span <= 120 {
            fmt.dateFormat = "HH:mm:ss"
        } else if span <= 86_400 {
            fmt.dateFormat = "HH:mm"
        } else if span <= 86_400 * 7 {
            fmt.dateFormat = "MMM d HH:mm"
        } else if span <= 86_400 * 120 {
            fmt.dateFormat = "MMM d"
        } else if span <= 86_400 * 730 {
            fmt.dateFormat = "MMM yyyy"
        } else {
            fmt.dateFormat = "yyyy"
        }
        return fmt.string(from: date)
    }
}

// MARK: - Collapsible Tree Block (LAZYAGENTS-323)

public struct ChatTreeNode: Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var label: String
    public var annotation: String?
    public var isFolder: Bool
    public var children: [ChatTreeNode]

    public init(
        id: String,
        label: String,
        annotation: String? = nil,
        isFolder: Bool,
        children: [ChatTreeNode] = []
    ) {
        self.id = id
        self.label = label
        self.annotation = annotation
        self.isFolder = isFolder
        self.children = children
    }

    public var allExpandableIDs: Set<String> {
        var out: Set<String> = []
        if !children.isEmpty { out.insert(id) }
        for child in children {
            out.formUnion(child.allExpandableIDs)
        }
        return out
    }
}

public struct ChatTreeSpec: Sendable, Equatable, Hashable {
    public var title: String?
    public var roots: [ChatTreeNode]

    public init(title: String? = nil, roots: [ChatTreeNode]) {
        self.title = title
        self.roots = roots
    }

    public var allExpandableIDs: Set<String> {
        roots.reduce(into: Set<String>()) { $0.formUnion($1.allExpandableIDs) }
    }

    public static func isTreeFence(_ info: String?) -> Bool {
        ChatFenceParsers.firstWord(of: info) == "tree"
    }

    /// Parsed by the Rust core (`rich_blocks/comparisons/tree.rs`), rebuilding the recursive
    /// `ChatTreeNode` forest from the flat Rust arena.
    public static func parse(_ code: String, info: String? = nil) -> Result<ChatTreeSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbTree(source: code, info: info) }, map: { spec in
            func buildNode(_ idx: UInt32) -> ChatTreeNode {
                let node = spec.nodes[Int(idx)]
                return ChatTreeNode(
                    id: node.id,
                    label: node.label,
                    annotation: node.annotation,
                    isFolder: node.isFolder,
                    children: node.children.map(buildNode)
                )
            }
            return ChatTreeSpec(
                title: spec.title,
                roots: spec.roots.map(buildNode)
            )
        })
    }
}

// MARK: - Before/After Image Comparison Slider (LAZYAGENTS-325)

public struct ChatImageRef: Sendable, Equatable, Hashable {
    public var raw: String
    public var primaryPath: String
    public var fallbackPath: String?

    public init(raw: String, primaryPath: String, fallbackPath: String? = nil) {
        self.raw = raw
        self.primaryPath = primaryPath
        self.fallbackPath = fallbackPath
    }

    public static func resolve(_ raw: String) -> ChatImageRef? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        if trimmed.hasPrefix("/api/v1/") {
            return ChatImageRef(raw: trimmed, primaryPath: trimmed)
        }
        if trimmed.lowercased().hasPrefix("library:") {
            let id = String(trimmed.dropFirst("library:".count)).trimmingCharacters(in: .whitespaces)
            guard ChatFenceParsers.isUUID(id) else { return nil }
            return ChatImageRef(raw: trimmed, primaryPath: "/api/v1/library/\(id.lowercased())/content")
        }
        if trimmed.lowercased().hasPrefix("attachment:") {
            let id = String(trimmed.dropFirst("attachment:".count)).trimmingCharacters(in: .whitespaces)
            guard ChatFenceParsers.isUUID(id) else { return nil }
            return ChatImageRef(raw: trimmed, primaryPath: "/api/v1/chat-attachments/\(id.lowercased())/content")
        }
        if ChatFenceParsers.isUUID(trimmed) {
            let id = trimmed.lowercased()
            return ChatImageRef(
                raw: trimmed,
                primaryPath: "/api/v1/library/\(id)/content",
                fallbackPath: "/api/v1/chat-attachments/\(id)/content"
            )
        }
        return nil
    }
}

public struct ChatCompareImagesSpec: Sendable, Equatable, Hashable {
    public var title: String?
    public var subtitle: String?
    public var before: ChatImageRef
    public var after: ChatImageRef
    public var beforeLabel: String
    public var afterLabel: String

    public init(
        title: String? = nil,
        subtitle: String? = nil,
        before: ChatImageRef,
        after: ChatImageRef,
        beforeLabel: String = "Before",
        afterLabel: String = "After"
    ) {
        self.title = title
        self.subtitle = subtitle
        self.before = before
        self.after = after
        self.beforeLabel = beforeLabel
        self.afterLabel = afterLabel
    }

    public static func isCompareImagesFence(_ info: String?) -> Bool {
        ChatFenceParsers.firstWord(of: info) == "compare-images"
    }

    /// Parsed by the Rust core (`rich_blocks/comparisons/compare_images.rs`).
    public static func parse(_ code: String) -> Result<ChatCompareImagesSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbCompareImages(source: code) }, map: { spec in
            ChatCompareImagesSpec(
                title: spec.title,
                subtitle: spec.subtitle,
                before: ChatImageRef(raw: spec.before.raw, primaryPath: spec.before.primaryPath, fallbackPath: spec.before.fallbackPath),
                after: ChatImageRef(raw: spec.after.raw, primaryPath: spec.after.primaryPath, fallbackPath: spec.after.fallbackPath),
                beforeLabel: spec.beforeLabel,
                afterLabel: spec.afterLabel
            )
        })
    }
}
