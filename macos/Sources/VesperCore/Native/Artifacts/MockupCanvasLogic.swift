import CoreGraphics
import VesperClient

extension ShWsResizeHandle {
    public func anchor(in r: CGRect) -> CGPoint {
        let out = shWsMockupHandleAnchor(
            handle: self,
            r: ShWsRect(x: Double(r.minX), y: Double(r.minY), width: Double(r.width), height: Double(r.height))
        )
        return CGPoint(x: out.x, y: out.y)
    }

    /// The rect after dragging this handle by `d` (same space as `r`), never flipped or empty.
    public func resized(_ r: CGRect, by d: CGSize) -> CGRect {
        let out = shWsMockupHandleResized(
            handle: self,
            r: ShWsRect(x: Double(r.minX), y: Double(r.minY), width: Double(r.width), height: Double(r.height)),
            delta: ShWsSize(width: Double(d.width), height: Double(d.height))
        )
        return CGRect(x: out.x, y: out.y, width: out.width, height: out.height)
    }
}
