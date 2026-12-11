//! Canvas scroll wheel zoom/pan math, backdrop luminance resolution, and Design infinite-canvas camera.

pub const DEFAULT_ZOOM_SENSITIVITY: f64 = 0.0035;
pub const LINE_SCROLL_SCALE: f64 = 16.0;
pub const MAX_EXPONENT_MAGNITUDE: f64 = 0.5;
pub const DESIGN_MIN_ZOOM: f64 = 0.02;
pub const DESIGN_MAX_ZOOM: f64 = 8.0;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KlCanvasScrollInput {
    pub delta_x: f64,
    pub delta_y: f64,
    pub has_precise_deltas: bool,
    #[uniffi(default = false)]
    pub is_momentum: bool,
    #[uniffi(default = false)]
    pub command: bool,
    #[uniffi(default = false)]
    pub control: bool,
    #[uniffi(default = false)]
    pub shift: bool,
    #[uniffi(default = 0.0)]
    pub location_x: f64,
    #[uniffi(default = 0.0)]
    pub location_y: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum KlCanvasScrollAction {
    Zoom {
        factor: f64,
        anchor_x: f64,
        anchor_y: f64,
    },
    Pan {
        dx: f64,
        dy: f64,
    },
    Ignore,
}

pub fn interpret_scroll(
    input: &KlCanvasScrollInput,
    zoom_sensitivity: f64,
) -> KlCanvasScrollAction {
    let scale = if input.has_precise_deltas {
        1.0
    } else {
        LINE_SCROLL_SCALE
    };
    if input.command || input.control {
        if input.is_momentum || input.delta_y == 0.0 {
            return KlCanvasScrollAction::Ignore;
        }
        let raw_exp = input.delta_y * scale * zoom_sensitivity;
        let clamped_exp = raw_exp.clamp(-MAX_EXPONENT_MAGNITUDE, MAX_EXPONENT_MAGNITUDE);
        let factor = clamped_exp.exp();
        if !factor.is_finite() || factor <= 0.0 {
            return KlCanvasScrollAction::Ignore;
        }
        return KlCanvasScrollAction::Zoom {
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
        return KlCanvasScrollAction::Ignore;
    }
    KlCanvasScrollAction::Pan { dx, dy }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum KlCanvasBackdropColor {
    ExplicitHex { hex: String },
    ThemeSurfaceSunken,
}

pub fn resolve_design_backdrop(page_background_hex: Option<&str>) -> KlCanvasBackdropColor {
    if let Some(hex) = page_background_hex {
        let trimmed = hex.trim();
        if !trimmed.is_empty() {
            return KlCanvasBackdropColor::ExplicitHex {
                hex: trimmed.to_string(),
            };
        }
    }
    KlCanvasBackdropColor::ThemeSurfaceSunken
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

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct KlDesignCamera {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct KlPoint2D {
    pub x: f64,
    pub y: f64,
}

impl KlDesignCamera {
    pub const INITIAL: Self = Self {
        x: -80.0,
        y: -80.0,
        z: 1.0,
    };

    pub fn world_to_screen(&self, pt: KlPoint2D) -> KlPoint2D {
        KlPoint2D {
            x: (pt.x - self.x) * self.z,
            y: (pt.y - self.y) * self.z,
        }
    }

    pub fn screen_to_world(&self, pt: KlPoint2D) -> KlPoint2D {
        KlPoint2D {
            x: pt.x / self.z + self.x,
            y: pt.y / self.z + self.y,
        }
    }

    pub fn zoomed(&self, factor: f64, anchor: KlPoint2D) -> Self {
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

#[uniffi::export]
pub fn kl_canvas_interpret_scroll(
    input: KlCanvasScrollInput,
    zoom_sensitivity: f64,
) -> KlCanvasScrollAction {
    interpret_scroll(&input, zoom_sensitivity)
}

#[uniffi::export]
pub fn kl_canvas_resolve_design_backdrop(
    page_background_hex: Option<String>,
) -> KlCanvasBackdropColor {
    resolve_design_backdrop(page_background_hex.as_deref())
}

#[uniffi::export]
pub fn kl_canvas_is_hex_dark(hex: String) -> bool {
    is_hex_dark(&hex)
}

#[uniffi::export]
pub fn kl_canvas_camera_world_to_screen(camera: KlDesignCamera, point: KlPoint2D) -> KlPoint2D {
    camera.world_to_screen(point)
}

#[uniffi::export]
pub fn kl_canvas_camera_screen_to_world(camera: KlDesignCamera, point: KlPoint2D) -> KlPoint2D {
    camera.screen_to_world(point)
}

#[uniffi::export]
pub fn kl_canvas_camera_zoomed(
    camera: KlDesignCamera,
    factor: f64,
    anchor: KlPoint2D,
) -> KlDesignCamera {
    camera.zoomed(factor, anchor)
}

#[uniffi::export]
pub fn kl_canvas_camera_panned(camera: KlDesignCamera, dx: f64, dy: f64) -> KlDesignCamera {
    camera.panned(dx, dy)
}

#[uniffi::export]
pub fn kl_canvas_camera_fit(
    box_x: f64,
    box_y: f64,
    box_w: f64,
    box_h: f64,
    viewport_w: f64,
    viewport_h: f64,
    pad: f64,
) -> KlDesignCamera {
    KlDesignCamera::fit(box_x, box_y, box_w, box_h, viewport_w, viewport_h, pad)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_scroll_zooms_symmetrically_and_ignores_momentum() {
        let zoom_in = interpret_scroll(
            &KlCanvasScrollInput {
                delta_x: 0.0,
                delta_y: 40.0,
                has_precise_deltas: true,
                is_momentum: false,
                command: true,
                control: false,
                shift: false,
                location_x: 320.0,
                location_y: 180.0,
            },
            DEFAULT_ZOOM_SENSITIVITY,
        );
        let zoom_out = interpret_scroll(
            &KlCanvasScrollInput {
                delta_x: 0.0,
                delta_y: -40.0,
                has_precise_deltas: true,
                is_momentum: false,
                command: true,
                control: false,
                shift: false,
                location_x: 100.0,
                location_y: 200.0,
            },
            DEFAULT_ZOOM_SENSITIVITY,
        );
        match (zoom_in, zoom_out) {
            (
                KlCanvasScrollAction::Zoom {
                    factor: fi,
                    anchor_x: 320.0,
                    anchor_y: 180.0,
                },
                KlCanvasScrollAction::Zoom { factor: fo, .. },
            ) => {
                assert!(fi > 1.0 && fo < 1.0);
                assert!((fi * fo - 1.0).abs() < 1e-9);
            }
            other => panic!("unexpected: {other:?}"),
        }

        let momentum = interpret_scroll(
            &KlCanvasScrollInput {
                delta_x: 0.0,
                delta_y: 25.0,
                has_precise_deltas: true,
                is_momentum: true,
                command: true,
                control: false,
                shift: false,
                location_x: 0.0,
                location_y: 0.0,
            },
            DEFAULT_ZOOM_SENSITIVITY,
        );
        assert_eq!(momentum, KlCanvasScrollAction::Ignore);
    }

    #[test]
    fn shift_scroll_pans_horizontally_and_backdrop_luminance() {
        let pan = interpret_scroll(
            &KlCanvasScrollInput {
                delta_x: 0.0,
                delta_y: -3.0,
                has_precise_deltas: false,
                is_momentum: false,
                command: false,
                control: false,
                shift: true,
                location_x: 0.0,
                location_y: 0.0,
            },
            DEFAULT_ZOOM_SENSITIVITY,
        );
        assert_eq!(pan, KlCanvasScrollAction::Pan { dx: -48.0, dy: 0.0 });
        assert!(is_hex_dark("#110F19"));
        assert!(is_hex_dark("#000"));
        assert!(!is_hex_dark("#FFFFFF"));
        assert_eq!(
            resolve_design_backdrop(Some("  ")),
            KlCanvasBackdropColor::ThemeSurfaceSunken
        );
    }

    #[test]
    fn design_camera_zoom_keeps_anchor_stationary() {
        let cam = KlDesignCamera {
            x: 100.0,
            y: 50.0,
            z: 1.5,
        };
        let anchor = KlPoint2D { x: 420.0, y: 260.0 };
        let world_before = cam.screen_to_world(anchor);
        let zoomed = cam.zoomed(1.4, anchor);
        assert!((zoomed.z - 2.1).abs() < 1e-9);
        let screen_after = zoomed.world_to_screen(world_before);
        assert!((screen_after.x - anchor.x).abs() < 1e-6);
        assert!((screen_after.y - anchor.y).abs() < 1e-6);
    }
}
