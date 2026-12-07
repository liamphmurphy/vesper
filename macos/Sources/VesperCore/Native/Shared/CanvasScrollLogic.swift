import CoreGraphics
import Foundation
import VesperClient

// MARK: - Canvas Scroll Wheel Logic (Cmd/Ctrl+Scroll Zoom & Trackpad Pan)

/// Normalized scroll-wheel event data extracted from `NSEvent` in local top-left canvas coordinates.
public typealias CanvasScrollInput = KlCanvasScrollInput

/// Interpreted canvas viewport action from a scroll-wheel event.
public typealias CanvasScrollAction = KlCanvasScrollAction

public enum CanvasScrollLogic: Sendable {
    /// Exponential zoom gain per point of scroll delta (matches smooth Figma/Vesper feel).
    public static let defaultZoomSensitivity: Double = 0.0035
    /// Line-to-point multiplier for non-precise (notched) scroll wheels.
    public static let lineScrollScale: Double = 16.0
    /// Per-event exponent clamp so a rogue scroll spike cannot jump zoom wildly.
    public static let maxExponentMagnitude: Double = 0.5

    /// Interprets an AppKit scroll-wheel event into either a pointer-anchored zoom (when Command
    /// or Control is held) or a screen-space pan (otherwise).
    public static func interpret(
        _ input: CanvasScrollInput,
        zoomSensitivity: Double = defaultZoomSensitivity
    ) -> CanvasScrollAction {
        klCanvasInterpretScroll(input: input, zoomSensitivity: zoomSensitivity)
    }
}

// MARK: - Canvas Backdrop Theme Resolution

public typealias CanvasBackdropColor = KlCanvasBackdropColor

public enum CanvasBackdropLogic: Sendable {
    /// Resolves the infinite canvas backdrop color. When a design page does not declare an explicit
    /// `background`, falls back to Vesper's current theme (`surface-sunken`) rather than the
    /// document's content token `mode`, so canvases stay dark on dark themes.
    public static func resolveDesignBackdrop(pageBackgroundHex: String?) -> CanvasBackdropColor {
        klCanvasResolveDesignBackdrop(pageBackgroundHex: pageBackgroundHex)
    }

    /// Returns true when an RGB/RRGGBB/RRGGBBAA hex color has perceived luminance below 0.5.
    public static func isHexDark(_ hex: String) -> Bool {
        klCanvasIsHexDark(hex: hex)
    }
}

// MARK: - Design Infinite Canvas Camera

public typealias DesignCamera = KlDesignCamera

extension KlDesignCamera {
    public static let minZoom: Double = 0.02
    public static let maxZoom: Double = 8.0
    public static let initial = DesignCamera(x: -80, y: -80, z: 1)

    public func worldToScreen(_ pt: CGPoint) -> CGPoint {
        let res = klCanvasCameraWorldToScreen(camera: self, point: KlPoint2D(x: pt.x, y: pt.y))
        return CGPoint(x: res.x, y: res.y)
    }

    public func screenToWorld(_ pt: CGPoint) -> CGPoint {
        let res = klCanvasCameraScreenToWorld(camera: self, point: KlPoint2D(x: pt.x, y: pt.y))
        return CGPoint(x: res.x, y: res.y)
    }

    /// Zooms by `factor` around a screen-space `anchor`, keeping the world point beneath it stationary.
    public func zoomed(by factor: Double, around anchor: CGPoint) -> DesignCamera {
        klCanvasCameraZoomed(camera: self, factor: factor, anchor: KlPoint2D(x: anchor.x, y: anchor.y))
    }

    /// Pans by a screen-space delta `(dx, dy)` in points (positive shifts content right/down).
    public func panned(dx: Double, dy: Double) -> DesignCamera {
        klCanvasCameraPanned(camera: self, dx: dx, dy: dy)
    }

    public static func fit(box: DesignBox, viewport: CGSize, pad: Double = 64) -> DesignCamera {
        klCanvasCameraFit(
            boxX: box.x,
            boxY: box.y,
            boxW: box.w,
            boxH: box.h,
            viewportW: viewport.width,
            viewportH: viewport.height,
            pad: pad
        )
    }
}
