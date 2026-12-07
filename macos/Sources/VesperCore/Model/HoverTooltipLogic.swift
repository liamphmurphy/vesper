import Foundation
import VesperClient

/// Screen-coordinate geometry primitives for pure tooltip placement math in `VesperCore`.
/// Uses macOS screen coordinates where `minY` is the bottom edge and `maxY` is the top edge.
public typealias TooltipPoint = ShNavTooltipPoint

public typealias TooltipSize = ShNavTooltipSize

public typealias TooltipRect = ShNavTooltipRect

extension ShNavTooltipRect {
    public var minX: Double { x }
    public var midX: Double { x + width / 2 }
    public var maxX: Double { x + width }
    public var minY: Double { y }
    public var midY: Double { y + height / 2 }
    public var maxY: Double { y + height }
}

public typealias TooltipPlacement = ShNavTooltipPlacement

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
        shNavTooltipOrigin(
            anchor: anchor,
            tooltipSize: tooltipSize,
            visibleFrame: visibleFrame,
            gap: gap,
            edgePadding: edgePadding,
            placement: placement
        )
    }
}
