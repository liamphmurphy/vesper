//! Flowchart and state-diagram node shapes: sizing, outlines for edge clipping, and SVG drawing.

use std::f64::consts::PI;

use super::svg::{SvgBuilder, svg_num};
use super::{EmMermaidPoint, EmMermaidRect, EmMermaidSize};

pub const PAD_X: f64 = 16.0;
pub const PAD_Y: f64 = 10.0;
pub const CYLINDER_RY: f64 = 7.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MermaidShape {
    Rect,
    Round,
    Stadium,
    Subroutine,
    Cylinder,
    Circle,
    DoubleCircle,
    Rhombus,
    Hexagon,
    LeanRight,
    LeanLeft,
    Trapezoid,
    TrapezoidAlt,
    Asymmetric,
}

impl MermaidShape {
    pub fn size(self, text: EmMermaidSize) -> EmMermaidSize {
        let w = text.width;
        let h = text.height;
        match self {
            Self::Rect | Self::Round => EmMermaidSize {
                width: w + PAD_X * 2.0,
                height: h + PAD_Y * 2.0,
            },
            Self::Stadium => {
                let bh = h + PAD_Y * 2.0;
                EmMermaidSize {
                    width: w + PAD_X * 2.0 + bh / 2.0,
                    height: bh,
                }
            }
            Self::Subroutine => EmMermaidSize {
                width: w + PAD_X * 2.0 + 16.0,
                height: h + PAD_Y * 2.0,
            },
            Self::Cylinder => EmMermaidSize {
                width: w + PAD_X * 2.0,
                height: h + PAD_Y * 2.0 + CYLINDER_RY * 2.0,
            },
            Self::Circle => {
                let d = w.max(h) + PAD_Y * 2.0 + 4.0;
                EmMermaidSize {
                    width: d,
                    height: d,
                }
            }
            Self::DoubleCircle => {
                let d = w.max(h) + PAD_Y * 2.0 + 14.0;
                EmMermaidSize {
                    width: d,
                    height: d,
                }
            }
            Self::Rhombus => {
                let bh = (h * 2.0 + 12.0).max(52.0);
                let bw = (w + 16.0) / (1.0 - (h + 4.0) / bh);
                EmMermaidSize {
                    width: bw.max(bh),
                    height: bh,
                }
            }
            Self::Hexagon | Self::LeanRight | Self::LeanLeft | Self::Asymmetric => {
                let bh = h + PAD_Y * 2.0;
                EmMermaidSize {
                    width: w + PAD_X * 2.0 + bh * 0.5,
                    height: bh,
                }
            }
            Self::Trapezoid | Self::TrapezoidAlt => {
                let bh = h + PAD_Y * 2.0;
                EmMermaidSize {
                    width: w + PAD_X * 2.0 + bh,
                    height: bh,
                }
            }
        }
    }

    pub fn text_offset(self, r: EmMermaidRect) -> EmMermaidPoint {
        match self {
            Self::Cylinder => EmMermaidPoint {
                x: 0.0,
                y: CYLINDER_RY / 2.0,
            },
            Self::Asymmetric => EmMermaidPoint {
                x: r.height * 0.125,
                y: 0.0,
            },
            _ => EmMermaidPoint { x: 0.0, y: 0.0 },
        }
    }

    pub fn outline(self, r: EmMermaidRect) -> Option<Vec<EmMermaidPoint>> {
        let (x, y, w, h) = (r.x, r.y, r.width, r.height);
        match self {
            Self::Rect | Self::Round | Self::Subroutine | Self::Cylinder => None,
            Self::Rhombus => Some(vec![
                EmMermaidPoint { x: x + w / 2.0, y },
                EmMermaidPoint {
                    x: x + w,
                    y: y + h / 2.0,
                },
                EmMermaidPoint {
                    x: x + w / 2.0,
                    y: y + h,
                },
                EmMermaidPoint { x, y: y + h / 2.0 },
            ]),
            Self::Hexagon => {
                let s = h / 4.0;
                Some(vec![
                    EmMermaidPoint { x: x + s, y },
                    EmMermaidPoint { x: x + w - s, y },
                    EmMermaidPoint {
                        x: x + w,
                        y: y + h / 2.0,
                    },
                    EmMermaidPoint {
                        x: x + w - s,
                        y: y + h,
                    },
                    EmMermaidPoint { x: x + s, y: y + h },
                    EmMermaidPoint { x, y: y + h / 2.0 },
                ])
            }
            Self::LeanRight
            | Self::LeanLeft
            | Self::Trapezoid
            | Self::TrapezoidAlt
            | Self::Asymmetric => Some(self.polygon(r)),
            Self::Circle | Self::DoubleCircle | Self::Stadium => {
                let pts = (0..48)
                    .map(|k| {
                        let t = (k as f64) / 48.0 * 2.0 * PI;
                        if self == Self::Stadium {
                            let rr = h / 2.0;
                            let cx = if t.cos() >= 0.0 { x + w - rr } else { x + rr };
                            EmMermaidPoint {
                                x: cx + rr * t.cos(),
                                y: y + h / 2.0 + rr * t.sin(),
                            }
                        } else {
                            EmMermaidPoint {
                                x: r.mid_x() + w / 2.0 * t.cos(),
                                y: r.mid_y() + h / 2.0 * t.sin(),
                            }
                        }
                    })
                    .collect();
                Some(pts)
            }
        }
    }

    fn polygon(self, r: EmMermaidRect) -> Vec<EmMermaidPoint> {
        let (x, y, w, h) = (r.x, r.y, r.width, r.height);
        match self {
            Self::LeanRight => {
                let s = h * 0.5;
                vec![
                    EmMermaidPoint { x: x + s, y },
                    EmMermaidPoint { x: x + w, y },
                    EmMermaidPoint {
                        x: x + w - s,
                        y: y + h,
                    },
                    EmMermaidPoint { x, y: y + h },
                ]
            }
            Self::LeanLeft => {
                let s = h * 0.5;
                vec![
                    EmMermaidPoint { x, y },
                    EmMermaidPoint { x: x + w - s, y },
                    EmMermaidPoint { x: x + w, y: y + h },
                    EmMermaidPoint { x: x + s, y: y + h },
                ]
            }
            Self::Trapezoid => {
                let s = h * 0.5;
                vec![
                    EmMermaidPoint { x: x + s, y },
                    EmMermaidPoint { x: x + w - s, y },
                    EmMermaidPoint { x: x + w, y: y + h },
                    EmMermaidPoint { x, y: y + h },
                ]
            }
            Self::TrapezoidAlt => {
                let s = h * 0.5;
                vec![
                    EmMermaidPoint { x, y },
                    EmMermaidPoint { x: x + w, y },
                    EmMermaidPoint {
                        x: x + w - s,
                        y: y + h,
                    },
                    EmMermaidPoint { x: x + s, y: y + h },
                ]
            }
            Self::Asymmetric => {
                let s = h * 0.25;
                vec![
                    EmMermaidPoint { x, y },
                    EmMermaidPoint { x: x + w, y },
                    EmMermaidPoint { x: x + w, y: y + h },
                    EmMermaidPoint { x, y: y + h },
                    EmMermaidPoint {
                        x: x + s,
                        y: y + h / 2.0,
                    },
                ]
            }
            _ => Vec::new(),
        }
    }

    pub fn draw(
        self,
        svg: &mut SvgBuilder,
        r: EmMermaidRect,
        fill: &str,
        stroke: &str,
        width: f64,
        dash: Option<&str>,
    ) {
        match self {
            Self::Rect => svg.rect(r, 0.0, fill, Some(stroke), Some(width), dash, None),
            Self::Round => svg.rect(r, 8.0, fill, Some(stroke), Some(width), dash, None),
            Self::Stadium => svg.rect(
                r,
                r.height / 2.0,
                fill,
                Some(stroke),
                Some(width),
                dash,
                None,
            ),
            Self::Subroutine => {
                svg.rect(r, 0.0, fill, Some(stroke), Some(width), dash, None);
                svg.line(
                    EmMermaidPoint {
                        x: r.x + 8.0,
                        y: r.y,
                    },
                    EmMermaidPoint {
                        x: r.x + 8.0,
                        y: r.max_y(),
                    },
                    stroke,
                    width,
                    None,
                );
                svg.line(
                    EmMermaidPoint {
                        x: r.max_x() - 8.0,
                        y: r.y,
                    },
                    EmMermaidPoint {
                        x: r.max_x() - 8.0,
                        y: r.max_y(),
                    },
                    stroke,
                    width,
                    None,
                );
            }
            Self::Cylinder => {
                let ry = CYLINDER_RY;
                let a = r.width / 2.0;
                let cx = r.mid_x();
                let top = r.y + ry;
                let bottom = r.max_y() - ry;
                let body = format!(
                    "M{},{} {} L{},{} {} Z",
                    svg_num(r.x),
                    svg_num(top),
                    half_ellipse(cx, top, a, ry, true, false),
                    svg_num(r.max_x()),
                    svg_num(bottom),
                    half_ellipse(cx, bottom, a, ry, false, true)
                );
                svg.path(&body, fill, Some(stroke), Some(width), dash, None, None);
                let rim = format!(
                    "M{},{} {}",
                    svg_num(r.x),
                    svg_num(top),
                    half_ellipse(cx, top, a, ry, false, false)
                );
                svg.path(&rim, "none", Some(stroke), Some(width), None, None, None);
            }
            Self::Circle => {
                svg.add(
                    "circle",
                    &[
                        ("cx", Some(svg_num(r.mid_x()))),
                        ("cy", Some(svg_num(r.mid_y()))),
                        ("r", Some(svg_num(r.width / 2.0))),
                        ("fill", Some(fill.to_string())),
                        ("stroke", Some(stroke.to_string())),
                        ("stroke-width", Some(svg_num(width))),
                        ("stroke-dasharray", dash.map(ToOwned::to_owned)),
                    ],
                );
            }
            Self::DoubleCircle => {
                svg.add(
                    "circle",
                    &[
                        ("cx", Some(svg_num(r.mid_x()))),
                        ("cy", Some(svg_num(r.mid_y()))),
                        ("r", Some(svg_num(r.width / 2.0))),
                        ("fill", Some(fill.to_string())),
                        ("stroke", Some(stroke.to_string())),
                        ("stroke-width", Some(svg_num(width))),
                        ("stroke-dasharray", dash.map(ToOwned::to_owned)),
                    ],
                );
                svg.add(
                    "circle",
                    &[
                        ("cx", Some(svg_num(r.mid_x()))),
                        ("cy", Some(svg_num(r.mid_y()))),
                        ("r", Some(svg_num(r.width / 2.0 - 5.0))),
                        ("fill", Some("none".to_string())),
                        ("stroke", Some(stroke.to_string())),
                        ("stroke-width", Some(svg_num(width))),
                    ],
                );
            }
            _ => {
                let pts = self.outline(r).unwrap_or_default();
                svg.polygon(&pts, fill, Some(stroke), Some(width), dash);
            }
        }
    }
}

pub fn half_ellipse(cx: f64, cy: f64, a: f64, b: f64, upper: bool, reversed: bool) -> String {
    let k = 0.5523;
    let s = if upper { -1.0 } else { 1.0 };
    if !reversed {
        format!(
            "C{},{} {},{} {},{} C{},{} {},{} {},{}",
            svg_num(cx - a),
            svg_num(cy + s * k * b),
            svg_num(cx - k * a),
            svg_num(cy + s * b),
            svg_num(cx),
            svg_num(cy + s * b),
            svg_num(cx + k * a),
            svg_num(cy + s * b),
            svg_num(cx + a),
            svg_num(cy + s * k * b),
            svg_num(cx + a),
            svg_num(cy)
        )
    } else {
        format!(
            "C{},{} {},{} {},{} C{},{} {},{} {},{}",
            svg_num(cx + a),
            svg_num(cy + s * k * b),
            svg_num(cx + k * a),
            svg_num(cy + s * b),
            svg_num(cx),
            svg_num(cy + s * b),
            svg_num(cx - k * a),
            svg_num(cy + s * b),
            svg_num(cx - a),
            svg_num(cy + s * k * b),
            svg_num(cx - a),
            svg_num(cy)
        )
    }
}
