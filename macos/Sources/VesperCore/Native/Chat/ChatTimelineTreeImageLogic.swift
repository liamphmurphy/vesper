import Foundation
import VesperClient

// MARK: - Timeline & Waterfall Block (LAZYAGENTS-320)

public typealias ChatTimelineAxisMode = RbTimelineAxisMode
public typealias ChatTimelineSpec = RbTimelineSpec
public typealias ChatTimelineItem = RbTimelineItem
public typealias ChatTimelineTick = RbTimelineTick

extension RbTimelineItem: Identifiable {}

extension RbTimelineSpec {
    public static func isTimelineFence(_ info: String?) -> Bool {
        let w = ChatFenceParsers.firstWord(of: info)
        return w == "timeline" || w == "waterfall"
    }

    /// Parsed by the Rust core (`rich_blocks/comparisons/timeline.rs`).
    public static func parse(_ code: String) -> Result<ChatTimelineSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbTimeline(source: code) }, map: { $0 })
    }
}

// MARK: - Collapsible Tree Block (LAZYAGENTS-323)

extension ChatTreeNode {
    public var allExpandableIDs: Set<String> {
        var out: Set<String> = []
        if !children.isEmpty { out.insert(id) }
        for child in children {
            out.formUnion(child.allExpandableIDs)
        }
        return out
    }
}

extension ChatTreeSpec {
    public var allExpandableIDs: Set<String> {
        roots.reduce(into: Set<String>()) { $0.formUnion($1.allExpandableIDs) }
    }
    public static func isTreeFence(_ info: String?) -> Bool {
        ChatFenceParsers.firstWord(of: info) == "tree"
    }
    public static func parse(_ code: String, info: String? = nil) -> Result<ChatTreeSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbTree(source: code, info: info) }) { spec in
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
        }
    }
}

// MARK: - Before/After Image Comparison Slider (LAZYAGENTS-325)

public typealias ChatImageRef = RbCompareImagesRef

extension RbCompareImagesRef {
    public init(raw: String, primaryPath: String) {
        self.init(raw: raw, primaryPath: primaryPath, fallbackPath: nil)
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

public typealias ChatCompareImagesSpec = RbCompareImagesSpec

extension RbCompareImagesSpec {
    public init(before: ChatImageRef, after: ChatImageRef) {
        self.init(title: nil, subtitle: nil, before: before, after: after, beforeLabel: "Before", afterLabel: "After")
    }

    public static func isCompareImagesFence(_ info: String?) -> Bool {
        ChatFenceParsers.firstWord(of: info) == "compare-images"
    }

    /// Parsed by the Rust core (`rich_blocks/comparisons/compare_images.rs`).
    public static func parse(_ code: String) -> Result<ChatCompareImagesSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbCompareImages(source: code) }, map: { $0 })
    }
}
