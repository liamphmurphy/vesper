#if os(macOS)
import AppKit
import VesperClient

/// Vertical spacing and container dimensions reserved for one paragraph's inline embed group.
public struct KnowledgeInlineEmbedMetrics: Sendable, Equatable {
    public var size: CGSize
    public var topGap: CGFloat
    public var bottomGap: CGFloat

    public init(size: CGSize, topGap: CGFloat, bottomGap: CGFloat) {
        self.size = size
        self.topGap = topGap
        self.bottomGap = bottomGap
    }
}

/// TextKit 2 layout math anchoring inline embed containers directly beneath their source paragraphs.
/// Pure rect/metrics math is delegated to the Rust client core (`domains/knowledge/editor/embed_layout.rs`).
@MainActor
public enum KnowledgeInlineEmbedLayout {
    public static let bottomGap: CGFloat = 8

    public static func metrics(
        measuredSize: CGSize,
        isCollapsedStandalone: Bool
    ) -> KnowledgeInlineEmbedMetrics {
        let m = keEmbedLayoutMetrics(
            measuredWidth: Double(measuredSize.width),
            measuredHeight: Double(measuredSize.height),
            isCollapsedStandalone: isCollapsedStandalone
        )
        return KnowledgeInlineEmbedMetrics(
            size: CGSize(width: CGFloat(m.width), height: CGFloat(m.height)),
            topGap: CGFloat(m.topGap),
            bottomGap: CGFloat(m.bottomGap)
        )
    }
}
#endif
