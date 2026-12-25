import CoreGraphics
import Foundation
import VesperClient

// MARK: - Design Infinite Canvas Camera

public typealias DesignCamera = KlDesignCamera

extension KlDesignCamera {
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
