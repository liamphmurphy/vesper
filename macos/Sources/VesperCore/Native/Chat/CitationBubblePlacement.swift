import Foundation
import VesperClient

/// Pure placement and display metadata for the floating citation bubble.
/// Uses macOS screen coordinates (`minY` is bottom, `maxY` is top) for panel framing,
/// and SwiftUI top-down normalized coordinates (`0...1`) for the spring scale anchor.
public enum CitationBubblePlacement: Sendable {
    public struct Placement: Sendable, Equatable {
        /// Bottom-left screen origin for the bubble's content frame (excluding outer shadow padding).
        public var origin: TooltipPoint
        /// `true` when the bubble is placed above the citation badge, `false` when flipped below.
        public var placedAbove: Bool
        /// Normalized horizontal animation anchor (`0...1`) aligned with the citation badge.
        public var anchorUnitX: Double
        /// Normalized vertical animation anchor (`1.0` when placed above, `0.0` when placed below).
        public var anchorUnitY: Double

        public init(origin: TooltipPoint, placedAbove: Bool, anchorUnitX: Double, anchorUnitY: Double) {
            self.origin = origin
            self.placedAbove = placedAbove
            self.anchorUnitX = anchorUnitX
            self.anchorUnitY = anchorUnitY
        }
    }

    /// Places a square citation bubble above `anchor` by default (keeping the reading line visible
    /// beneath it), flipping below when there isn't enough room above, and clamping horizontally
    /// inside `visibleFrame`.
    public static func place(
        anchor: TooltipRect,
        bubbleSize: TooltipSize,
        visibleFrame: TooltipRect,
        gap: Double = 8,
        edgePadding: Double = 10
    ) -> Placement {
        let rust = ccChatCitationBubblePlace(
            anchor: CcChatRect(x: anchor.x, y: anchor.y, width: anchor.width, height: anchor.height),
            bubbleSize: CcChatSize(width: bubbleSize.width, height: bubbleSize.height),
            visibleFrame: CcChatRect(
                x: visibleFrame.x,
                y: visibleFrame.y,
                width: visibleFrame.width,
                height: visibleFrame.height
            ),
            gap: gap,
            edgePadding: edgePadding
        )
        return Placement(
            origin: TooltipPoint(x: rust.originX, y: rust.originY),
            placedAbove: rust.placedAbove,
            anchorUnitX: rust.anchorUnitX,
            anchorUnitY: rust.anchorUnitY
        )
    }

    /// Best human-readable name for a cited source, preferring fetched preview title,
    /// then the source's own title, wiki ref, host, or raw URL.
    public static func displayTitle(source: ChatListedSource, previewTitle: String?) -> String {
        ccChatCitationDisplayTitle(
            sourceTitle: source.title,
            sourceUrl: source.url,
            sourceRef: source.ref,
            previewTitle: previewTitle
        )
    }

    /// Secondary host or Knowledge path shown as the source's link label.
    public static func displayDestination(source: ChatListedSource, previewSite: String?) -> String {
        ccChatCitationDisplayDestination(
            sourceUrl: source.url,
            sourceRef: source.ref,
            previewSite: previewSite
        )
    }

    /// Actionable destination: external URL string for web sources, or `/wiki/...` path for Knowledge refs.
    public static func destination(source: ChatListedSource) -> Destination? {
        guard let rust = ccChatCitationDestination(sourceUrl: source.url, sourceRef: source.ref) else {
            return nil
        }
        switch rust {
        case .external(let url):
            return .external(url)
        case .knowledgePath(let path):
            return .knowledgePath(path)
        }
    }

    public enum Destination: Sendable, Equatable {
        case external(String)
        case knowledgePath(String)
    }
}
