//! Coordinate mapping and resize handle geometry for the SVG mockup canvas (`MockupCanvasLogic.swift`).

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ShWsRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ShWsPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ShWsSize {
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShWsResizeHandle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

/// Maps a point in root user space to canvas view points.
#[uniffi::export]
pub fn sh_ws_mockup_point(view_box: ShWsRect, zoom: f64, p: ShWsPoint) -> ShWsPoint {
    ShWsPoint {
        x: (p.x - view_box.x) * zoom,
        y: (p.y - view_box.y) * zoom,
    }
}

/// Returns the anchor point of a resize handle on a normalized rectangle.
#[uniffi::export]
pub fn sh_ws_mockup_handle_anchor(handle: ShWsResizeHandle, r: ShWsRect) -> ShWsPoint {
    let min_x = r.x.min(r.x + r.width);
    let max_x = r.x.max(r.x + r.width);
    let min_y = r.y.min(r.y + r.height);
    let max_y = r.y.max(r.y + r.height);
    let mid_x = (min_x + max_x) / 2.0;
    let mid_y = (min_y + max_y) / 2.0;

    match handle {
        ShWsResizeHandle::TopLeft => ShWsPoint { x: min_x, y: min_y },
        ShWsResizeHandle::Top => ShWsPoint { x: mid_x, y: min_y },
        ShWsResizeHandle::TopRight => ShWsPoint { x: max_x, y: min_y },
        ShWsResizeHandle::Right => ShWsPoint { x: max_x, y: mid_y },
        ShWsResizeHandle::BottomRight => ShWsPoint { x: max_x, y: max_y },
        ShWsResizeHandle::Bottom => ShWsPoint { x: mid_x, y: max_y },
        ShWsResizeHandle::BottomLeft => ShWsPoint { x: min_x, y: max_y },
        ShWsResizeHandle::Left => ShWsPoint { x: min_x, y: mid_y },
    }
}

/// Returns the resized rect after dragging `handle` by `delta`, never flipped or empty (min 1x1).
#[uniffi::export]
pub fn sh_ws_mockup_handle_resized(
    handle: ShWsResizeHandle,
    r: ShWsRect,
    delta: ShWsSize,
) -> ShWsRect {
    let mut min_x = r.x.min(r.x + r.width);
    let mut max_x = r.x.max(r.x + r.width);
    let mut min_y = r.y.min(r.y + r.height);
    let mut max_y = r.y.max(r.y + r.height);

    match handle {
        ShWsResizeHandle::TopLeft => {
            min_x += delta.width;
            min_y += delta.height;
        }
        ShWsResizeHandle::Top => {
            min_y += delta.height;
        }
        ShWsResizeHandle::TopRight => {
            max_x += delta.width;
            min_y += delta.height;
        }
        ShWsResizeHandle::Right => {
            max_x += delta.width;
        }
        ShWsResizeHandle::BottomRight => {
            max_x += delta.width;
            max_y += delta.height;
        }
        ShWsResizeHandle::Bottom => {
            max_y += delta.height;
        }
        ShWsResizeHandle::BottomLeft => {
            min_x += delta.width;
            max_y += delta.height;
        }
        ShWsResizeHandle::Left => {
            min_x += delta.width;
        }
    }

    let x0 = min_x.min(max_x);
    let x1 = min_x.max(max_x);
    let y0 = min_y.min(max_y);
    let y1 = min_y.max(max_y);
    ShWsRect {
        x: x0,
        y: y0,
        width: (x1 - x0).max(1.0),
        height: (y1 - y0).max(1.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_user_point_to_screen() {
        let vb = ShWsRect {
            x: -10.0,
            y: 20.0,
            width: 200.0,
            height: 100.0,
        };
        let zoom = 1.5;
        assert_eq!(
            sh_ws_mockup_point(vb, zoom, ShWsPoint { x: -10.0, y: 20.0 }),
            ShWsPoint { x: 0.0, y: 0.0 }
        );
    }

    #[test]
    fn resize_handles_move_edges_and_never_flip() {
        let r = ShWsRect {
            x: 10.0,
            y: 10.0,
            width: 100.0,
            height: 50.0,
        };
        assert_eq!(
            sh_ws_mockup_handle_resized(
                ShWsResizeHandle::BottomRight,
                r,
                ShWsSize {
                    width: 20.0,
                    height: 10.0
                }
            ),
            ShWsRect {
                x: 10.0,
                y: 10.0,
                width: 120.0,
                height: 60.0
            }
        );
        assert_eq!(
            sh_ws_mockup_handle_resized(
                ShWsResizeHandle::Left,
                r,
                ShWsSize {
                    width: 30.0,
                    height: 99.0
                }
            ),
            ShWsRect {
                x: 40.0,
                y: 10.0,
                width: 70.0,
                height: 50.0
            }
        );
        assert_eq!(
            sh_ws_mockup_handle_anchor(ShWsResizeHandle::Top, r),
            ShWsPoint { x: 60.0, y: 10.0 }
        );
        assert_eq!(
            sh_ws_mockup_handle_resized(
                ShWsResizeHandle::Right,
                r,
                ShWsSize {
                    width: -150.0,
                    height: 0.0
                }
            ),
            ShWsRect {
                x: -40.0,
                y: 10.0,
                width: 50.0,
                height: 50.0
            }
        );
    }
}
