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

    /// Extra vertical space reserved below the paragraph's text via `NSParagraphStyle.paragraphSpacing`.
    public var reservedSpacing: CGFloat {
        topGap + size.height + bottomGap
    }
}

/// Computed frame for a single paragraph's inline embed container in `LivePreviewNSTextView` coordinates.
public struct KnowledgeInlineEmbedFrame: Sendable, Equatable {
    public var groupID: String
    public var frame: CGRect
    public var bottomGap: CGFloat

    public init(groupID: String, frame: CGRect, bottomGap: CGFloat) {
        self.groupID = groupID
        self.frame = frame
        self.bottomGap = bottomGap
    }
}

/// TextKit 2 layout math anchoring inline embed containers directly beneath their source paragraphs.
/// Pure rect/metrics math is delegated to the Rust client core (`domains/knowledge/editor/embed_layout.rs`).
@MainActor
public enum KnowledgeInlineEmbedLayout {
    public static let collapsedStandaloneLineHeight: CGFloat = 2
    public static let collapsedTopGap: CGFloat = 4
    public static let standardTopGap: CGFloat = 8
    public static let bottomGap: CGFloat = 8
    public static let defaultPlaceholderSize = CGSize(width: 240, height: 52)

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

    /// Computes each embed group's frame in text-view coordinates from TextKit 2 layout fragments.
    public static func computeFrames(
        groups: [KnowledgeInlineEmbedParagraph],
        metricsByID: [String: KnowledgeInlineEmbedMetrics],
        contentStorage: NSTextContentStorage,
        layoutManager: NSTextLayoutManager,
        containerWidth: CGFloat,
        textContainerOrigin: CGPoint
    ) -> [KnowledgeInlineEmbedFrame] {
        guard !groups.isEmpty else { return [] }
        let docStart = contentStorage.documentRange.location
        let textLength = contentStorage.attributedString?.length ?? 0
        layoutManager.ensureLayout(for: layoutManager.documentRange)

        var inputs: [KeEmbedFrameInput] = []
        inputs.reserveCapacity(groups.count)

        for group in groups {
            guard group.lineRange.location >= 0,
                  group.lineRange.location < textLength,
                  let loc = contentStorage.location(docStart, offsetBy: group.lineRange.location),
                  let fragment = layoutManager.textLayoutFragment(for: loc),
                  let metrics = metricsByID[group.id] else {
                continue
            }
            layoutManager.ensureLayout(for: fragment.rangeInElement)
            let fragFrame = fragment.layoutFragmentFrame
            let lastLineBottom = fragment.textLineFragments.last?.typographicBounds.maxY ?? 0
            inputs.append(KeEmbedFrameInput(
                groupId: group.id,
                fragMinY: Double(fragFrame.minY),
                lastLineBottom: Double(lastLineBottom),
                topGap: Double(metrics.topGap),
                metricsWidth: Double(metrics.size.width),
                metricsHeight: Double(metrics.size.height),
                bottomGap: Double(metrics.bottomGap),
                fillsContainerWidth: group.fillsContainerWidth
            ))
        }

        guard !inputs.isEmpty else { return [] }
        return keEmbedLayoutComputeFrames(
            items: inputs,
            containerWidth: Double(containerWidth),
            originX: Double(textContainerOrigin.x),
            originY: Double(textContainerOrigin.y)
        ).map { f in
            KnowledgeInlineEmbedFrame(
                groupID: f.groupId,
                frame: CGRect(
                    x: CGFloat(f.x),
                    y: CGFloat(f.y),
                    width: CGFloat(f.width),
                    height: CGFloat(f.height)
                ),
                bottomGap: CGFloat(f.bottomGap)
            )
        }
    }

    /// Total text-view height needed for both TextKit 2 text and all inline embeds, including
    /// any embed anchored to the final paragraph where TextKit 2 omits trailing paragraph spacing.
    public static func totalFittingHeight(
        usageBoundsHeight: CGFloat,
        embedFrames: [KnowledgeInlineEmbedFrame],
        verticalInset: CGFloat
    ) -> CGFloat {
        let frames = embedFrames.map { item in
            KeEmbedFrame(
                groupId: item.groupID,
                x: Double(item.frame.origin.x),
                y: Double(item.frame.origin.y),
                width: Double(item.frame.size.width),
                height: Double(item.frame.size.height),
                bottomGap: Double(item.bottomGap)
            )
        }
        return CGFloat(keEmbedLayoutTotalFittingHeight(
            usageBoundsHeight: Double(usageBoundsHeight),
            embedFrames: frames,
            verticalInset: Double(verticalInset)
        ))
    }
}
#endif
