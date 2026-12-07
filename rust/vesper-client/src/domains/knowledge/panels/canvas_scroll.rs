//! Canvas scroll wheel zoom/pan math, backdrop luminance resolution, and Design infinite-canvas camera.

use serde::{Deserialize, Serialize};

pub const DEFAULT_ZOOM_SENSITIVITY: f64 = 0.0035;
pub const LINE_SCROLL_SCALE: f64 = 16.0;
pub const MAX_EXPONENT_MAGNITUDE: f64 = 0.5;
pub const DESIGN_MIN_ZOOM: f64 = 0.02;
pub const DESIGN_MAX_ZOOM: f64 = 8.0;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasScrollInput {
    pub delta_x: f64,
    pub delta_y: f64,
    pub has_precise_deltas: bool,
    #[serde(default)]
    pub is_momentum: bool,
    #[serde(default)]
    pub command: bool,
    #[serde(default)]
    pub control: bool,
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub location_x: f64,
    #[serde(default)]
    pub location_y: f64,
    #[serde(default = "default_zoom_sensitivity")]
    pub zoom_sensitivity: f64,
}

fn default_zoom_sensitivity() -> f64 {
    DEFAULT_ZOOM_SENSITIVITY
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CanvasScrollAction {
    Zoom {
        factor: f64,
        #[serde(rename = "anchorX")]
        anchor_x: f64,
        #[serde(rename = "anchorY")]
        anchor_y: f64,
    },
    Pan {
        dx: f64,
        dy: f64,
    },
    Ignore,
}

pub fn interpret_scroll(input: &CanvasScrollInput) -> CanvasScrollAction {
    let scale = if input.has_precise_deltas {
        1.0
    } else {
        LINE_SCROLL_SCALE
    };
    if input.command || input.control {
        if input.is_momentum || input.delta_y == 0.0 {
            return CanvasScrollAction::Ignore;
        }
        let raw_exp = input.delta_y * scale * input.zoom_sensitivity;
        let clamped_exp = raw_exp.clamp(-MAX_EXPONENT_MAGNITUDE, MAX_EXPONENT_MAGNITUDE);
        let factor = clamped_exp.exp();
        if !factor.is_finite() || factor <= 0.0 {
            return CanvasScrollAction::Ignore;
        }
        return CanvasScrollAction::Zoom {
            factor,
            anchor_x: input.location_x,
            anchor_y: input.location_y,
        };
    }

    let (dx, dy) = if input.shift && input.delta_x == 0.0 && input.delta_y != 0.0 {
        (input.delta_y * scale, 0.0)
    } else {
        (input.delta_x * scale, input.delta_y * scale)
    };
    if dx == 0.0 && dy == 0.0 {
        return CanvasScrollAction::Ignore;
    }
    CanvasScrollAction::Pan { dx, dy }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CanvasBackdropColor {
    ExplicitHex { hex: String },
    ThemeSurfaceSunken,
}

pub fn resolve_design_backdrop(page_background_hex: Option<&str>) -> CanvasBackdropColor {
    if let Some(hex) = page_background_hex {
        let trimmed = hex.trim();
        if !trimmed.is_empty() {
            return CanvasBackdropColor::ExplicitHex {
                hex: trimmed.to_string(),
            };
        }
    }
    CanvasBackdropColor::ThemeSurfaceSunken
}

pub fn is_hex_dark(hex: &str) -> bool {
    let s = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
    let chars: Vec<char> = s.chars().collect();
    let (r, g, b) = if chars.len() == 3 || chars.len() == 4 {
        let parse_dup = |c: char| -> Option<f64> {
            let mut buf = String::with_capacity(2);
            buf.push(c);
            buf.push(c);
            u8::from_str_radix(&buf, 16).ok().map(|v| v as f64 / 255.0)
        };
        match (
            parse_dup(chars[0]),
            parse_dup(chars[1]),
            parse_dup(chars[2]),
        ) {
            (Some(r), Some(g), Some(b)) => (r, g, b),
            _ => return false,
        }
    } else if chars.len() >= 6 {
        let parse_pair = |a: char, b: char| -> Option<f64> {
            let mut buf = String::with_capacity(2);
            buf.push(a);
            buf.push(b);
            u8::from_str_radix(&buf, 16).ok().map(|v| v as f64 / 255.0)
        };
        match (
            parse_pair(chars[0], chars[1]),
            parse_pair(chars[2], chars[3]),
            parse_pair(chars[4], chars[5]),
        ) {
            (Some(r), Some(g), Some(b)) => (r, g, b),
            _ => return false,
        }
    } else {
        return false;
    };
    let luminance = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    luminance < 0.5
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DesignCamera {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point2D {
    pub x: f64,
    pub y: f64,
}

impl DesignCamera {
    pub const INITIAL: Self = Self {
        x: -80.0,
        y: -80.0,
        z: 1.0,
    };

    pub fn world_to_screen(&self, pt: Point2D) -> Point2D {
        Point2D {
            x: (pt.x - self.x) * self.z,
            y: (pt.y - self.y) * self.z,
        }
    }

    pub fn screen_to_world(&self, pt: Point2D) -> Point2D {
        Point2D {
            x: pt.x / self.z + self.x,
            y: pt.y / self.z + self.y,
        }
    }

    pub fn zoomed(&self, factor: f64, anchor: Point2D) -> Self {
        let next_z = (self.z * factor).clamp(DESIGN_MIN_ZOOM, DESIGN_MAX_ZOOM);
        let world = self.screen_to_world(anchor);
        Self {
            x: world.x - anchor.x / next_z,
            y: world.y - anchor.y / next_z,
            z: next_z,
        }
    }

    pub fn panned(&self, dx: f64, dy: f64) -> Self {
        Self {
            x: self.x - dx / self.z,
            y: self.y - dy / self.z,
            z: self.z,
        }
    }

    pub fn fit(
        box_x: f64,
        box_y: f64,
        box_w: f64,
        box_h: f64,
        viewport_w: f64,
        viewport_h: f64,
        pad: f64,
    ) -> Self {
        if viewport_w <= 10.0 || viewport_h <= 10.0 {
            return Self::INITIAL;
        }
        if box_w <= 0.0 || box_h <= 0.0 {
            return Self {
                x: -viewport_w / 2.0,
                y: -viewport_h / 2.0,
                z: 1.0,
            };
        }
        let zx = DESIGN_MIN_ZOOM.max((viewport_w - pad * 2.0) / box_w);
        let zy = DESIGN_MIN_ZOOM.max((viewport_h - pad * 2.0) / box_h);
        let z = 1.5_f64.min(zx.min(zy));
        let cx = box_x + box_w / 2.0;
        let cy = box_y + box_h / 2.0;
        Self {
            x: cx - viewport_w / (2.0 * z),
            y: cy - viewport_h / (2.0 * z),
            z,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackdropInput {
    page_background_hex: Option<String>,
}

#[derive(Debug, Deserialize)]
struct HexInput {
    hex: String,
}

#[derive(Debug, Serialize)]
struct BoolOutput {
    result: bool,
}

#[derive(Debug, Deserialize)]
struct CameraPointInput {
    camera: DesignCamera,
    point: Point2D,
}

#[derive(Debug, Deserialize)]
struct CameraZoomInput {
    camera: DesignCamera,
    factor: f64,
    anchor: Point2D,
}

#[derive(Debug, Deserialize)]
struct CameraPanInput {
    camera: DesignCamera,
    dx: f64,
    dy: f64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CameraFitInput {
    box_x: f64,
    box_y: f64,
    box_w: f64,
    box_h: f64,
    viewport_w: f64,
    viewport_h: f64,
    #[serde(default = "default_pad")]
    pad: f64,
}

fn default_pad() -> f64 {
    64.0
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "canvas.interpret_scroll" => {
            let input: CanvasScrollInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&interpret_scroll(&input)).map_err(|e| e.to_string())
        }
        "canvas.resolve_design_backdrop" => {
            let input: BackdropInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&resolve_design_backdrop(
                input.page_background_hex.as_deref(),
            ))
            .map_err(|e| e.to_string())
        }
        "canvas.is_hex_dark" => {
            let input: HexInput = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&BoolOutput {
                result: is_hex_dark(&input.hex),
            })
            .map_err(|e| e.to_string())
        }
        "canvas.camera_world_to_screen" => {
            let input: CameraPointInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&input.camera.world_to_screen(input.point))
                .map_err(|e| e.to_string())
        }
        "canvas.camera_screen_to_world" => {
            let input: CameraPointInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&input.camera.screen_to_world(input.point))
                .map_err(|e| e.to_string())
        }
        "canvas.camera_zoomed" => {
            let input: CameraZoomInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&input.camera.zoomed(input.factor, input.anchor))
                .map_err(|e| e.to_string())
        }
        "canvas.camera_panned" => {
            let input: CameraPanInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&input.camera.panned(input.dx, input.dy))
                .map_err(|e| e.to_string())
        }
        "canvas.camera_fit" => {
            let input: CameraFitInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let cam = DesignCamera::fit(
                input.box_x,
                input.box_y,
                input.box_w,
                input.box_h,
                input.viewport_w,
                input.viewport_h,
                input.pad,
            );
            serde_json::to_string(&cam).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown canvas op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_scroll_zooms_symmetrically_and_ignores_momentum() {
        let zoom_in = interpret_scroll(&CanvasScrollInput {
            delta_x: 0.0,
            delta_y: 40.0,
            has_precise_deltas: true,
            is_momentum: false,
            command: true,
            control: false,
            shift: false,
            location_x: 320.0,
            location_y: 180.0,
            zoom_sensitivity: DEFAULT_ZOOM_SENSITIVITY,
        });
        let zoom_out = interpret_scroll(&CanvasScrollInput {
            delta_x: 0.0,
            delta_y: -40.0,
            has_precise_deltas: true,
            is_momentum: false,
            command: true,
            control: false,
            shift: false,
            location_x: 100.0,
            location_y: 200.0,
            zoom_sensitivity: DEFAULT_ZOOM_SENSITIVITY,
        });
        match (zoom_in, zoom_out) {
            (
                CanvasScrollAction::Zoom {
                    factor: fi,
                    anchor_x: 320.0,
                    anchor_y: 180.0,
                },
                CanvasScrollAction::Zoom { factor: fo, .. },
            ) => {
                assert!(fi > 1.0 && fo < 1.0);
                assert!((fi * fo - 1.0).abs() < 1e-9);
            }
            other => panic!("unexpected: {other:?}"),
        }

        let momentum = interpret_scroll(&CanvasScrollInput {
            delta_x: 0.0,
            delta_y: 25.0,
            has_precise_deltas: true,
            is_momentum: true,
            command: true,
            control: false,
            shift: false,
            location_x: 0.0,
            location_y: 0.0,
            zoom_sensitivity: DEFAULT_ZOOM_SENSITIVITY,
        });
        assert_eq!(momentum, CanvasScrollAction::Ignore);
    }

    #[test]
    fn shift_scroll_pans_horizontally_and_backdrop_luminance() {
        let pan = interpret_scroll(&CanvasScrollInput {
            delta_x: 0.0,
            delta_y: -3.0,
            has_precise_deltas: false,
            is_momentum: false,
            command: false,
            control: false,
            shift: true,
            location_x: 0.0,
            location_y: 0.0,
            zoom_sensitivity: DEFAULT_ZOOM_SENSITIVITY,
        });
        assert_eq!(pan, CanvasScrollAction::Pan { dx: -48.0, dy: 0.0 });
        assert!(is_hex_dark("#110F19"));
        assert!(is_hex_dark("#000"));
        assert!(!is_hex_dark("#FFFFFF"));
        assert_eq!(
            resolve_design_backdrop(Some("  ")),
            CanvasBackdropColor::ThemeSurfaceSunken
        );
    }

    #[test]
    fn design_camera_zoom_keeps_anchor_stationary() {
        let cam = DesignCamera {
            x: 100.0,
            y: 50.0,
            z: 1.5,
        };
        let anchor = Point2D { x: 420.0, y: 260.0 };
        let world_before = cam.screen_to_world(anchor);
        let zoomed = cam.zoomed(1.4, anchor);
        assert!((zoomed.z - 2.1).abs() < 1e-9);
        let screen_after = zoomed.world_to_screen(world_before);
        assert!((screen_after.x - anchor.x).abs() < 1e-6);
        assert!((screen_after.y - anchor.y).abs() < 1e-6);
    }
}
