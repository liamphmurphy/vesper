import CoreGraphics
import VesperClient

/// Maps root user space to the canvas view's points at a zoom (points per user unit).
/// Backed by Rust core (`shell/workspace/mockup_canvas.rs`).
public struct MockupCanvasMapping: Equatable, Sendable {
    public var viewBox: CGRect
    public var zoom: CGFloat

    public init(viewBox: CGRect, zoom: CGFloat) {
        self.viewBox = viewBox
        self.zoom = zoom
    }

    private var rustViewBox: ShWsRect {
        ShWsRect(x: Double(viewBox.minX), y: Double(viewBox.minY), width: Double(viewBox.width), height: Double(viewBox.height))
    }

    public func point(_ p: CGPoint) -> CGPoint {
        let out = shWsMockupPoint(viewBox: rustViewBox, zoom: Double(zoom), p: ShWsPoint(x: Double(p.x), y: Double(p.y)))
        return CGPoint(x: out.x, y: out.y)
    }

    public func rect(_ r: CGRect) -> CGRect {
        let out = shWsMockupRect(
            viewBox: rustViewBox,
            zoom: Double(zoom),
            r: ShWsRect(x: Double(r.minX), y: Double(r.minY), width: Double(r.width), height: Double(r.height))
        )
        return CGRect(x: out.x, y: out.y, width: out.width, height: out.height)
    }

    public func user(_ p: CGPoint) -> CGPoint {
        let out = shWsMockupUser(viewBox: rustViewBox, zoom: Double(zoom), p: ShWsPoint(x: Double(p.x), y: Double(p.y)))
        return CGPoint(x: out.x, y: out.y)
    }

    public var size: CGSize {
        let out = shWsMockupSize(viewBox: rustViewBox, zoom: Double(zoom))
        return CGSize(width: out.width, height: out.height)
    }
}

public enum MockupResizeHandle: CaseIterable, Sendable {
    case topLeft, top, topRight, right, bottomRight, bottom, bottomLeft, left

    private var rustHandle: ShWsResizeHandle {
        switch self {
        case .topLeft: .topLeft
        case .top: .top
        case .topRight: .topRight
        case .right: .right
        case .bottomRight: .bottomRight
        case .bottom: .bottom
        case .bottomLeft: .bottomLeft
        case .left: .left
        }
    }

    public func anchor(in r: CGRect) -> CGPoint {
        let out = shWsMockupHandleAnchor(
            handle: rustHandle,
            r: ShWsRect(x: Double(r.minX), y: Double(r.minY), width: Double(r.width), height: Double(r.height))
        )
        return CGPoint(x: out.x, y: out.y)
    }

    /// The rect after dragging this handle by `d` (same space as `r`), never flipped or empty.
    public func resized(_ r: CGRect, by d: CGSize) -> CGRect {
        let out = shWsMockupHandleResized(
            handle: rustHandle,
            r: ShWsRect(x: Double(r.minX), y: Double(r.minY), width: Double(r.width), height: Double(r.height)),
            delta: ShWsSize(width: Double(d.width), height: Double(d.height))
        )
        return CGRect(x: out.x, y: out.y, width: out.width, height: out.height)
    }
}
