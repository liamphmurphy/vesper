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

    private struct MetricsReq: Encodable {
        let measured_width: Double
        let measured_height: Double
        let is_collapsed_standalone: Bool
    }

    private struct MetricsDTO: Decodable {
        let width: Double
        let height: Double
        let top_gap: Double
        let bottom_gap: Double
    }

    private struct FrameInputDTO: Encodable {
        let group_id: String
        let frag_min_y: Double
        let last_line_bottom: Double
        let top_gap: Double
        let metrics_width: Double
        let metrics_height: Double
        let bottom_gap: Double
        let fills_container_width: Bool
    }

    private struct FramesReq: Encodable {
        let items: [FrameInputDTO]
        let container_width: Double
        let origin_x: Double
        let origin_y: Double
    }

    private struct FrameDTO: Codable {
        let group_id: String
        let x: Double
        let y: Double
        let width: Double
        let height: Double
        let bottom_gap: Double
    }

    private struct FittingHeightReq: Encodable {
        let usage_bounds_height: Double
        let embed_frames: [FrameDTO]
        let vertical_inset: Double
    }

    public static func metrics(
        measuredSize: CGSize,
        isCollapsedStandalone: Bool
    ) -> KnowledgeInlineEmbedMetrics {
        let json = knEditorCall(
            op: "embed_layout.metrics",
            inputJson: RustBridge.encode(MetricsReq(
                measured_width: Double(measuredSize.width),
                measured_height: Double(measuredSize.height),
                is_collapsed_standalone: isCollapsedStandalone
            ))
        )
        if let dto = RustBridge.decode(MetricsDTO.self, from: json) {
            return KnowledgeInlineEmbedMetrics(
                size: CGSize(width: CGFloat(dto.width), height: CGFloat(dto.height)),
                topGap: CGFloat(dto.top_gap),
                bottomGap: CGFloat(dto.bottom_gap)
            )
        }
        return KnowledgeInlineEmbedMetrics(
            size: CGSize(width: max(1, ceil(measuredSize.width)), height: max(1, ceil(measuredSize.height))),
            topGap: isCollapsedStandalone ? collapsedTopGap : standardTopGap,
            bottomGap: bottomGap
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

        var inputs: [FrameInputDTO] = []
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
            inputs.append(FrameInputDTO(
                group_id: group.id,
                frag_min_y: Double(fragFrame.minY),
                last_line_bottom: Double(lastLineBottom),
                top_gap: Double(metrics.topGap),
                metrics_width: Double(metrics.size.width),
                metrics_height: Double(metrics.size.height),
                bottom_gap: Double(metrics.bottomGap),
                fills_container_width: group.fillsContainerWidth
            ))
        }

        guard !inputs.isEmpty else { return [] }
        let json = knEditorCall(
            op: "embed_layout.compute_frames",
            inputJson: RustBridge.encode(FramesReq(
                items: inputs,
                container_width: Double(containerWidth),
                origin_x: Double(textContainerOrigin.x),
                origin_y: Double(textContainerOrigin.y)
            ))
        )
        let dtos = RustBridge.decode([FrameDTO].self, from: json, fallback: [])
        return dtos.map { dto in
            KnowledgeInlineEmbedFrame(
                groupID: dto.group_id,
                frame: CGRect(
                    x: CGFloat(dto.x),
                    y: CGFloat(dto.y),
                    width: CGFloat(dto.width),
                    height: CGFloat(dto.height)
                ),
                bottomGap: CGFloat(dto.bottom_gap)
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
        let dtos = embedFrames.map { item in
            FrameDTO(
                group_id: item.groupID,
                x: Double(item.frame.origin.x),
                y: Double(item.frame.origin.y),
                width: Double(item.frame.size.width),
                height: Double(item.frame.size.height),
                bottom_gap: Double(item.bottomGap)
            )
        }
        let json = knEditorCall(
            op: "embed_layout.total_fitting_height",
            inputJson: RustBridge.encode(FittingHeightReq(
                usage_bounds_height: Double(usageBoundsHeight),
                embed_frames: dtos,
                vertical_inset: Double(verticalInset)
            ))
        )
        return CGFloat(RustBridge.decode(Double.self, from: json, fallback: Double(usageBoundsHeight)))
    }
}
#endif
