import Foundation
import VesperClient

/// Screen-coordinate geometry primitives for pure tooltip placement math in `VesperCore`.
/// Uses macOS screen coordinates where `minY` is the bottom edge and `maxY` is the top edge.
public struct TooltipPoint: Sendable, Equatable {
    public var x: Double
    public var y: Double

    public init(x: Double, y: Double) {
        self.x = x
        self.y = y
    }
}

public struct TooltipSize: Sendable, Equatable {
    public var width: Double
    public var height: Double

    public init(width: Double, height: Double) {
        self.width = width
        self.height = height
    }
}

public struct TooltipRect: Sendable, Equatable {
    public var x: Double
    public var y: Double
    public var width: Double
    public var height: Double

    public init(x: Double, y: Double, width: Double, height: Double) {
        self.x = x
        self.y = y
        self.width = width
        self.height = height
    }

    public var minX: Double { x }
    public var midX: Double { x + width / 2 }
    public var maxX: Double { x + width }
    public var minY: Double { y }
    public var midY: Double { y + height / 2 }
    public var maxY: Double { y + height }
}

public enum TooltipPlacement: Sendable, Equatable {
    /// Centered below the anchor (flipping above near the bottom edge).
    case below
    /// To the leading (left) side of the anchor, vertically centered (for the trailing right rail).
    case leading
}

/// Pure positioning and hover-delay policy for floating AppKit hover tooltips.
/// Backed by the Rust core (`shell/nav/hover_tooltip.rs`).
public enum HoverTooltipLogic: Sendable {
    /// Delay before showing the first tooltip from a cold hover.
    public static let coldDelayMs = 240
    /// Short delay when moving between icons while a tooltip is already visible or just dismissed.
    public static let warmDelayMs = 60
    /// Grace window after a tooltip dismisses during which the next hover uses `warmDelayMs`.
    public static let warmWindowMs = 350

    public static func delayMs(isCurrentlyVisible: Bool, elapsedSinceDismissMs: Int?) -> Int {
        Int(shNavTooltipDelayMs(
            isCurrentlyVisible: isCurrentlyVisible,
            elapsedSinceDismissMs: elapsedSinceDismissMs.map(Int64.init)
        ))
    }

    /// Places a tooltip relative to `anchor` in bottom-up screen coordinates, clamping cleanly to
    /// `visibleFrame` and flipping to the opposite side when the preferred side runs out of space.
    public static func origin(
        anchor: TooltipRect,
        tooltipSize: TooltipSize,
        visibleFrame: TooltipRect,
        gap: Double = 6,
        edgePadding: Double = 6,
        placement: TooltipPlacement = .below
    ) -> TooltipPoint {
        let rustPlacement: ShNavTooltipPlacement = switch placement {
        case .below: .below
        case .leading: .leading
        }
        let pt = shNavTooltipOrigin(
            anchor: ShNavTooltipRect(x: anchor.x, y: anchor.y, width: anchor.width, height: anchor.height),
            tooltipSize: ShNavTooltipSize(width: tooltipSize.width, height: tooltipSize.height),
            visibleFrame: ShNavTooltipRect(x: visibleFrame.x, y: visibleFrame.y, width: visibleFrame.width, height: visibleFrame.height),
            gap: gap,
            edgePadding: edgePadding,
            placement: rustPlacement
        )
        return TooltipPoint(x: pt.x, y: pt.y)
    }
}
