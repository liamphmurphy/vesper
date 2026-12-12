//! 64x64 harness character Bezier, keyframe, and vector draw-command engine.
//!
//! Drives the animated harness characters (Claude Code's robot, Codex's comet,
//! Antigravity's jet) on both macOS and iOS from a single Rust source of truth.
//! One coarse FFI call (`sc_harness_character_frame`) evaluates all CSS keyframes
//! at `time_sec` and returns a flat list of draw commands for the 64x64 viewBox.

use crate::character::ScCharacterState;

pub const HARNESS_VIEWBOX_SIZE: f64 = 64.0;
pub const HARNESS_PIVOT_X: f64 = 32.0;
pub const HARNESS_PIVOT_Y: f64 = 34.0;

// Palette (24-bit sRGB hex)
const COLOR_BLACK: u32 = 0x000000;
const COLOR_ROBOT: u32 = 0xF2A97E;
const COLOR_ROBOT_SPARK: u32 = 0xFFD6A0;
const COLOR_ROBOT_EYE: u32 = 0x30202B;
const COLOR_ROBOT_MOUTH: u32 = 0x70443D;
const COLOR_COMET: u32 = 0xB09AEF;
const COLOR_COMET_EYE: u32 = 0x30213F;
const COLOR_COMET_MOUTH: u32 = 0x65467F;
const COLOR_COMET_LIGHT: u32 = 0xDEC9FF;
const COLOR_JET: u32 = 0x78BFDE;
const COLOR_JET_FLAME: u32 = 0x94D5F4;
const COLOR_JET_CORE: u32 = 0xFFCB9F;
const COLOR_JET_WING: u32 = 0x4B85AD;
const COLOR_JET_VISOR: u32 = 0x21485E;
const COLOR_JET_EYE: u32 = 0xBDEAFF;
const COLOR_JET_DOT: u32 = 0xD0EFFF;

/// Which built-in harness character to draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ScHarnessKind {
    Robot,
    Comet,
    Jet,
}

/// Per-group CSS transform and opacity state about the 64x64 character pivot.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ScHarnessPose {
    pub tx: f64,
    pub ty: f64,
    pub rot_deg: f64,
    pub sx: f64,
    pub sy: f64,
    pub opacity: f64,
}

impl Default for ScHarnessPose {
    fn default() -> Self {
        Self::identity()
    }
}

impl ScHarnessPose {
    pub const fn identity() -> Self {
        Self {
            tx: 0.0,
            ty: 0.0,
            rot_deg: 0.0,
            sx: 1.0,
            sy: 1.0,
            opacity: 1.0,
        }
    }

    fn mixed(self, other: Self, f: f64) -> Self {
        Self {
            tx: self.tx + (other.tx - self.tx) * f,
            ty: self.ty + (other.ty - self.ty) * f,
            rot_deg: self.rot_deg + (other.rot_deg - self.rot_deg) * f,
            sx: self.sx + (other.sx - self.sx) * f,
            sy: self.sy + (other.sy - self.sy) * f,
            opacity: self.opacity + (other.opacity - self.opacity) * f,
        }
    }
}

/// A single vector path operation in the 64x64 Y-down viewBox.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Enum)]
pub enum ScHarnessPathOp {
    MoveTo { x: f64, y: f64 },
    LineTo { x: f64, y: f64 },
    QuadTo { cx: f64, cy: f64, x: f64, y: f64 },
    Close,
}

/// A single draw command for painting a harness character frame.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum ScHarnessDrawCmd {
    PushGroup {
        pose: ScHarnessPose,
    },
    PopGroup,
    FillRoundedRect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        r: f64,
        color_rgb: u32,
    },
    FillEllipse {
        cx: f64,
        cy: f64,
        rx: f64,
        ry: f64,
        color_rgb: u32,
    },
    FillPath {
        ops: Vec<ScHarnessPathOp>,
        color_rgb: u32,
    },
    StrokePath {
        ops: Vec<ScHarnessPathOp>,
        color_rgb: u32,
        width: f64,
        round_cap: bool,
    },
}

/// Complete evaluated frame for a harness character at a given timestamp.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ScHarnessFrame {
    pub viewbox_size: f64,
    pub pivot_x: f64,
    pub pivot_y: f64,
    pub commands: Vec<ScHarnessDrawCmd>,
}

/// Maps a harness identifier (`"claude-code"`, `"codex"`, `"antigravity"`) to its character kind.
#[uniffi::export]
pub fn sc_harness_kind_for_id(harness: String) -> Option<ScHarnessKind> {
    match harness.as_str() {
        "claude-code" => Some(ScHarnessKind::Robot),
        "codex" => Some(ScHarnessKind::Comet),
        "antigravity" => Some(ScHarnessKind::Jet),
        _ => None,
    }
}

/// Returns the primary sRGB hex color (`0xRRGGBB`) for a harness character.
#[uniffi::export]
pub fn sc_harness_color_rgb(kind: ScHarnessKind) -> u32 {
    match kind {
        ScHarnessKind::Robot => COLOR_ROBOT,
        ScHarnessKind::Comet => COLOR_COMET,
        ScHarnessKind::Jet => COLOR_JET,
    }
}

/// Returns whether a persona character state maps to the harness character's working animation loop.
#[uniffi::export]
pub fn sc_harness_is_working(state: ScCharacterState) -> bool {
    matches!(
        state,
        ScCharacterState::Working
            | ScCharacterState::Thinking
            | ScCharacterState::Reading
            | ScCharacterState::Coding
            | ScCharacterState::Creating
    )
}

/// Evaluates all keyframes for `kind` at `time_sec` and returns the complete 64x64 draw command list.
#[uniffi::export]
pub fn sc_harness_character_frame(
    kind: ScHarnessKind,
    working: bool,
    time_sec: f64,
) -> ScHarnessFrame {
    let t = if time_sec.is_finite() { time_sec } else { 0.0 };
    let mut cmds = Vec::with_capacity(48);

    let blink = motion_blink().pose_at(t);
    let shadow = motion_shadow().pose_at(t);

    match kind {
        ScHarnessKind::Robot => {
            push_shadow(&mut cmds, shadow, 58.0, 17.0, 3.0);

            let leg_a = if working {
                motion_leg().pose_at(t)
            } else {
                ScHarnessPose::identity()
            };
            let leg_b = if working {
                motion_leg_b().pose_at(t)
            } else {
                ScHarnessPose::identity()
            };
            for (x, y, w, h, pose) in [
                (15.0, 43.0, 6.0, 11.0, leg_a),
                (25.0, 43.0, 5.0, 12.0, leg_b),
                (35.0, 43.0, 5.0, 12.0, leg_a),
                (44.0, 43.0, 6.0, 11.0, leg_b),
            ] {
                cmds.push(ScHarnessDrawCmd::PushGroup { pose });
                cmds.push(ScHarnessDrawCmd::FillRoundedRect {
                    x,
                    y,
                    w,
                    h,
                    r: 2.0,
                    color_rgb: COLOR_ROBOT,
                });
                cmds.push(ScHarnessDrawCmd::PopGroup);
            }

            let body = if working {
                motion_tap().pose_at(t)
            } else {
                motion_breathe().pose_at(t)
            };
            cmds.push(ScHarnessDrawCmd::PushGroup { pose: body });
            cmds.push(ScHarnessDrawCmd::FillRoundedRect {
                x: 7.0,
                y: 28.0,
                w: 7.0,
                h: 12.0,
                r: 3.0,
                color_rgb: COLOR_ROBOT,
            });
            cmds.push(ScHarnessDrawCmd::FillRoundedRect {
                x: 50.0,
                y: 28.0,
                w: 7.0,
                h: 12.0,
                r: 3.0,
                color_rgb: COLOR_ROBOT,
            });
            cmds.push(ScHarnessDrawCmd::FillRoundedRect {
                x: 12.0,
                y: 20.0,
                w: 40.0,
                h: 27.0,
                r: 6.0,
                color_rgb: COLOR_ROBOT,
            });
            cmds.push(ScHarnessDrawCmd::StrokePath {
                ops: vec![
                    ScHarnessPathOp::MoveTo { x: 32.0, y: 20.0 },
                    ScHarnessPathOp::LineTo { x: 32.0, y: 14.0 },
                ],
                color_rgb: COLOR_ROBOT,
                width: 3.0,
                round_cap: false,
            });
            if working {
                cmds.push(ScHarnessDrawCmd::PushGroup {
                    pose: motion_twinkle().pose_at(t),
                });
                cmds.push(ScHarnessDrawCmd::FillEllipse {
                    cx: 32.0,
                    cy: 12.0,
                    rx: 3.0,
                    ry: 3.0,
                    color_rgb: COLOR_ROBOT_SPARK,
                });
                cmds.push(ScHarnessDrawCmd::PopGroup);
            }
            cmds.push(ScHarnessDrawCmd::PushGroup { pose: blink });
            cmds.push(ScHarnessDrawCmd::FillRoundedRect {
                x: 22.0,
                y: 29.0,
                w: 4.0,
                h: 6.0,
                r: 1.5,
                color_rgb: COLOR_ROBOT_EYE,
            });
            cmds.push(ScHarnessDrawCmd::FillRoundedRect {
                x: 39.0,
                y: 29.0,
                w: 4.0,
                h: 6.0,
                r: 1.5,
                color_rgb: COLOR_ROBOT_EYE,
            });
            cmds.push(ScHarnessDrawCmd::PopGroup);
            cmds.push(ScHarnessDrawCmd::StrokePath {
                ops: vec![
                    ScHarnessPathOp::MoveTo { x: 29.0, y: 39.0 },
                    ScHarnessPathOp::QuadTo {
                        cx: 33.0,
                        cy: 42.0,
                        x: 37.0,
                        y: 38.0,
                    },
                ],
                color_rgb: COLOR_ROBOT_MOUTH,
                width: 1.5,
                round_cap: true,
            });
            cmds.push(ScHarnessDrawCmd::PopGroup);
        }

        ScHarnessKind::Comet => {
            push_shadow(&mut cmds, shadow, 58.0, 15.0, 2.5);

            if working {
                let mut trail_pose = ScHarnessPose::identity();
                trail_pose.opacity = 0.4;
                cmds.push(ScHarnessDrawCmd::PushGroup { pose: trail_pose });
                cmds.push(ScHarnessDrawCmd::StrokePath {
                    ops: vec![
                        ScHarnessPathOp::MoveTo { x: 8.0, y: 43.0 },
                        ScHarnessPathOp::LineTo { x: 3.0, y: 50.0 },
                        ScHarnessPathOp::MoveTo { x: 13.0, y: 48.0 },
                        ScHarnessPathOp::LineTo { x: 9.0, y: 54.0 },
                        ScHarnessPathOp::MoveTo { x: 7.0, y: 35.0 },
                        ScHarnessPathOp::LineTo { x: 2.0, y: 39.0 },
                    ],
                    color_rgb: COLOR_COMET,
                    width: 3.0,
                    round_cap: true,
                });
                cmds.push(ScHarnessDrawCmd::PopGroup);
            }

            let body = if working {
                motion_comet().pose_at(t)
            } else {
                motion_float(5.0).pose_at(t)
            };
            cmds.push(ScHarnessDrawCmd::PushGroup { pose: body });
            cmds.push(ScHarnessDrawCmd::FillPath {
                ops: vec![
                    ScHarnessPathOp::MoveTo { x: 32.0, y: 10.0 },
                    ScHarnessPathOp::QuadTo {
                        cx: 35.0,
                        cy: 24.0,
                        x: 48.0,
                        y: 18.0,
                    },
                    ScHarnessPathOp::QuadTo {
                        cx: 42.0,
                        cy: 29.0,
                        x: 55.0,
                        y: 34.0,
                    },
                    ScHarnessPathOp::QuadTo {
                        cx: 42.0,
                        cy: 35.0,
                        x: 45.0,
                        y: 49.0,
                    },
                    ScHarnessPathOp::QuadTo {
                        cx: 34.0,
                        cy: 42.0,
                        x: 26.0,
                        y: 54.0,
                    },
                    ScHarnessPathOp::QuadTo {
                        cx: 24.0,
                        cy: 40.0,
                        x: 11.0,
                        y: 43.0,
                    },
                    ScHarnessPathOp::QuadTo {
                        cx: 20.0,
                        cy: 32.0,
                        x: 10.0,
                        y: 24.0,
                    },
                    ScHarnessPathOp::QuadTo {
                        cx: 24.0,
                        cy: 25.0,
                        x: 32.0,
                        y: 10.0,
                    },
                    ScHarnessPathOp::Close,
                ],
                color_rgb: COLOR_COMET,
            });
            cmds.push(ScHarnessDrawCmd::PushGroup { pose: blink });
            cmds.push(ScHarnessDrawCmd::FillEllipse {
                cx: 28.0,
                cy: 31.0,
                rx: 2.0,
                ry: 3.0,
                color_rgb: COLOR_COMET_EYE,
            });
            cmds.push(ScHarnessDrawCmd::FillEllipse {
                cx: 39.0,
                cy: 31.0,
                rx: 2.0,
                ry: 3.0,
                color_rgb: COLOR_COMET_EYE,
            });
            cmds.push(ScHarnessDrawCmd::PopGroup);
            cmds.push(ScHarnessDrawCmd::StrokePath {
                ops: vec![
                    ScHarnessPathOp::MoveTo { x: 31.0, y: 37.0 },
                    ScHarnessPathOp::QuadTo {
                        cx: 34.0,
                        cy: 40.0,
                        x: 37.0,
                        y: 36.0,
                    },
                ],
                color_rgb: COLOR_COMET_MOUTH,
                width: 1.5,
                round_cap: true,
            });
            cmds.push(ScHarnessDrawCmd::PopGroup);

            if working {
                cmds.push(ScHarnessDrawCmd::PushGroup {
                    pose: motion_orbit().pose_at(t),
                });
                cmds.push(ScHarnessDrawCmd::FillEllipse {
                    cx: 55.0,
                    cy: 15.0,
                    rx: 2.0,
                    ry: 2.0,
                    color_rgb: COLOR_COMET_LIGHT,
                });
                cmds.push(ScHarnessDrawCmd::StrokePath {
                    ops: vec![
                        ScHarnessPathOp::MoveTo { x: 11.0, y: 9.0 },
                        ScHarnessPathOp::LineTo { x: 11.0, y: 15.0 },
                        ScHarnessPathOp::MoveTo { x: 8.0, y: 12.0 },
                        ScHarnessPathOp::LineTo { x: 14.0, y: 12.0 },
                    ],
                    color_rgb: COLOR_COMET_LIGHT,
                    width: 1.5,
                    round_cap: false,
                });
                cmds.push(ScHarnessDrawCmd::PopGroup);
            }
        }

        ScHarnessKind::Jet => {
            push_shadow(&mut cmds, shadow, 59.0, 15.0, 2.5);

            let body = if working {
                motion_boost().pose_at(t)
            } else {
                motion_float(4.0).pose_at(t)
            };
            cmds.push(ScHarnessDrawCmd::PushGroup { pose: body });
            if working {
                cmds.push(ScHarnessDrawCmd::PushGroup {
                    pose: motion_flame().pose_at(t),
                });
                cmds.push(ScHarnessDrawCmd::FillPath {
                    ops: vec![
                        ScHarnessPathOp::MoveTo { x: 23.0, y: 45.0 },
                        ScHarnessPathOp::QuadTo {
                            cx: 20.0,
                            cy: 56.0,
                            x: 26.0,
                            y: 59.0,
                        },
                        ScHarnessPathOp::QuadTo {
                            cx: 31.0,
                            cy: 52.0,
                            x: 28.0,
                            y: 45.0,
                        },
                        ScHarnessPathOp::MoveTo { x: 36.0, y: 45.0 },
                        ScHarnessPathOp::QuadTo {
                            cx: 33.0,
                            cy: 56.0,
                            x: 39.0,
                            y: 59.0,
                        },
                        ScHarnessPathOp::QuadTo {
                            cx: 44.0,
                            cy: 52.0,
                            x: 41.0,
                            y: 45.0,
                        },
                    ],
                    color_rgb: COLOR_JET_FLAME,
                });
                cmds.push(ScHarnessDrawCmd::FillPath {
                    ops: vec![
                        ScHarnessPathOp::MoveTo { x: 25.0, y: 45.0 },
                        ScHarnessPathOp::LineTo { x: 26.0, y: 54.0 },
                        ScHarnessPathOp::LineTo { x: 28.0, y: 45.0 },
                        ScHarnessPathOp::Close,
                        ScHarnessPathOp::MoveTo { x: 37.0, y: 45.0 },
                        ScHarnessPathOp::LineTo { x: 39.0, y: 54.0 },
                        ScHarnessPathOp::LineTo { x: 41.0, y: 45.0 },
                        ScHarnessPathOp::Close,
                    ],
                    color_rgb: COLOR_JET_CORE,
                });
                cmds.push(ScHarnessDrawCmd::PopGroup);
            }
            cmds.push(ScHarnessDrawCmd::FillRoundedRect {
                x: 11.0,
                y: 26.0,
                w: 8.0,
                h: 21.0,
                r: 4.0,
                color_rgb: COLOR_JET_WING,
            });
            cmds.push(ScHarnessDrawCmd::FillRoundedRect {
                x: 45.0,
                y: 26.0,
                w: 8.0,
                h: 21.0,
                r: 4.0,
                color_rgb: COLOR_JET_WING,
            });
            cmds.push(ScHarnessDrawCmd::FillRoundedRect {
                x: 18.0,
                y: 14.0,
                w: 28.0,
                h: 34.0,
                r: 14.0,
                color_rgb: COLOR_JET,
            });
            cmds.push(ScHarnessDrawCmd::FillRoundedRect {
                x: 21.0,
                y: 25.0,
                w: 22.0,
                h: 13.0,
                r: 6.0,
                color_rgb: COLOR_JET_VISOR,
            });
            cmds.push(ScHarnessDrawCmd::PushGroup { pose: blink });
            cmds.push(ScHarnessDrawCmd::FillEllipse {
                cx: 28.0,
                cy: 31.0,
                rx: 1.8,
                ry: 2.4,
                color_rgb: COLOR_JET_EYE,
            });
            cmds.push(ScHarnessDrawCmd::FillEllipse {
                cx: 37.0,
                cy: 31.0,
                rx: 1.8,
                ry: 2.4,
                color_rgb: COLOR_JET_EYE,
            });
            cmds.push(ScHarnessDrawCmd::PopGroup);
            cmds.push(ScHarnessDrawCmd::FillRoundedRect {
                x: 22.0,
                y: 44.0,
                w: 7.0,
                h: 7.0,
                r: 3.0,
                color_rgb: COLOR_JET,
            });
            cmds.push(ScHarnessDrawCmd::FillRoundedRect {
                x: 35.0,
                y: 44.0,
                w: 7.0,
                h: 7.0,
                r: 3.0,
                color_rgb: COLOR_JET,
            });
            cmds.push(ScHarnessDrawCmd::FillEllipse {
                cx: 32.0,
                cy: 42.0,
                rx: 1.3,
                ry: 1.3,
                color_rgb: COLOR_JET_DOT,
            });
            cmds.push(ScHarnessDrawCmd::PopGroup);
        }
    }

    ScHarnessFrame {
        viewbox_size: HARNESS_VIEWBOX_SIZE,
        pivot_x: HARNESS_PIVOT_X,
        pivot_y: HARNESS_PIVOT_Y,
        commands: cmds,
    }
}

fn push_shadow(cmds: &mut Vec<ScHarnessDrawCmd>, shadow: ScHarnessPose, cy: f64, rx: f64, ry: f64) {
    cmds.push(ScHarnessDrawCmd::PushGroup { pose: shadow });
    cmds.push(ScHarnessDrawCmd::FillEllipse {
        cx: 32.0,
        cy,
        rx,
        ry,
        color_rgb: COLOR_BLACK,
    });
    cmds.push(ScHarnessDrawCmd::PopGroup);
}

// MARK: - CSS Keyframe & Bezier Engine

#[derive(Debug, Clone, Copy)]
enum Easing {
    Linear,
    Ease,
    EaseInOut,
    Steps2,
}

impl Easing {
    fn apply(self, x: f64) -> f64 {
        match self {
            Self::Linear => x,
            Self::Ease => cubic_bezier(0.25, 0.1, 0.25, 1.0, x),
            Self::EaseInOut => cubic_bezier(0.42, 0.0, 0.58, 1.0, x),
            Self::Steps2 => (x * 2.0).floor() / 2.0,
        }
    }
}

/// CSS `cubic-bezier(x1, y1, x2, y2)` solved for `y` at time `x` via 24-step bisection.
fn cubic_bezier(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    let at = |a: f64, b: f64, s: f64| {
        3.0 * a * s * (1.0 - s) * (1.0 - s) + 3.0 * b * s * s * (1.0 - s) + s * s * s
    };
    let mut lo = 0.0;
    let mut hi = 1.0;
    let mut s = x;
    for _ in 0..24 {
        s = (lo + hi) * 0.5;
        if at(x1, x2, s) < x {
            lo = s;
        } else {
            hi = s;
        }
    }
    at(y1, y2, s)
}

struct Keyframes {
    duration: f64,
    delay: f64,
    easing: Easing,
    alternate: bool,
    base: ScHarnessPose,
    frames: Vec<(f64, ScHarnessPose)>,
}

impl Keyframes {
    fn new(
        duration: f64,
        delay: f64,
        easing: Easing,
        alternate: bool,
        base: ScHarnessPose,
        frames: &[(f64, ScHarnessPose)],
    ) -> Self {
        let mut all = Vec::with_capacity(frames.len() + 2);
        if frames.first().map(|f| f.0) != Some(0.0) {
            all.push((0.0, base));
        }
        all.extend_from_slice(frames);
        if all.last().map(|f| f.0) != Some(1.0) {
            all.push((1.0, base));
        }
        Self {
            duration,
            delay,
            easing,
            alternate,
            base,
            frames: all,
        }
    }

    fn pose_at(&self, t: f64) -> ScHarnessPose {
        if self.duration <= 0.0 {
            return self.base;
        }
        let period = if self.alternate { 2.0 } else { 1.0 };
        let mut p = ((t - self.delay) / self.duration) % period;
        if p < 0.0 {
            p += period;
        }
        if self.alternate && p >= 1.0 {
            p = 2.0 - p;
        }
        for i in 1..self.frames.len() {
            let b = self.frames[i];
            if p <= b.0 || i == self.frames.len() - 1 {
                let a = self.frames[i - 1];
                let f = if b.0 > a.0 {
                    (p - a.0) / (b.0 - a.0)
                } else {
                    1.0
                };
                return a.1.mixed(b.1, self.easing.apply(f.clamp(0.0, 1.0)));
            }
        }
        self.base
    }
}

fn pose_ty(ty: f64) -> ScHarnessPose {
    ScHarnessPose {
        ty,
        ..ScHarnessPose::identity()
    }
}

fn pose_opacity(opacity: f64) -> ScHarnessPose {
    ScHarnessPose {
        opacity,
        ..ScHarnessPose::identity()
    }
}

fn motion_blink() -> Keyframes {
    Keyframes::new(
        6.0,
        0.0,
        Easing::Ease,
        false,
        ScHarnessPose::identity(),
        &[
            (0.42, ScHarnessPose::identity()),
            (0.44, pose_opacity(0.1)),
            (0.46, ScHarnessPose::identity()),
        ],
    )
}

fn motion_breathe() -> Keyframes {
    Keyframes::new(
        4.8,
        0.0,
        Easing::EaseInOut,
        false,
        ScHarnessPose::identity(),
        &[(0.5, pose_ty(-1.0))],
    )
}

fn motion_tap() -> Keyframes {
    Keyframes::new(
        0.65,
        0.0,
        Easing::EaseInOut,
        false,
        ScHarnessPose::identity(),
        &[
            (
                0.25,
                ScHarnessPose {
                    ty: -2.0,
                    rot_deg: -2.0,
                    ..ScHarnessPose::identity()
                },
            ),
            (
                0.5,
                ScHarnessPose {
                    ty: 0.0,
                    rot_deg: 2.0,
                    ..ScHarnessPose::identity()
                },
            ),
            (
                0.75,
                ScHarnessPose {
                    ty: -2.0,
                    rot_deg: -2.0,
                    ..ScHarnessPose::identity()
                },
            ),
        ],
    )
}

fn motion_leg() -> Keyframes {
    Keyframes::new(
        0.65,
        0.0,
        Easing::EaseInOut,
        false,
        ScHarnessPose::identity(),
        &[(0.5, pose_ty(-3.0))],
    )
}

fn motion_leg_b() -> Keyframes {
    Keyframes::new(
        0.65,
        -0.325,
        Easing::EaseInOut,
        false,
        ScHarnessPose::identity(),
        &[(0.5, pose_ty(-3.0))],
    )
}

fn motion_float(duration: f64) -> Keyframes {
    Keyframes::new(
        duration,
        0.0,
        Easing::EaseInOut,
        false,
        ScHarnessPose::identity(),
        &[(
            0.5,
            ScHarnessPose {
                ty: -3.0,
                rot_deg: 2.0,
                ..ScHarnessPose::identity()
            },
        )],
    )
}

fn motion_comet() -> Keyframes {
    Keyframes::new(
        1.5,
        0.0,
        Easing::EaseInOut,
        false,
        ScHarnessPose::identity(),
        &[(
            0.5,
            ScHarnessPose {
                tx: 2.0,
                ty: -2.0,
                rot_deg: 7.0,
                ..ScHarnessPose::identity()
            },
        )],
    )
}

fn motion_orbit() -> Keyframes {
    Keyframes::new(
        2.0,
        0.0,
        Easing::Linear,
        false,
        ScHarnessPose::identity(),
        &[(
            1.0,
            ScHarnessPose {
                rot_deg: 360.0,
                ..ScHarnessPose::identity()
            },
        )],
    )
}

fn motion_boost() -> Keyframes {
    Keyframes::new(
        0.7,
        0.0,
        Easing::EaseInOut,
        false,
        ScHarnessPose::identity(),
        &[(0.5, pose_ty(-3.0))],
    )
}

fn motion_flame() -> Keyframes {
    Keyframes::new(
        0.22,
        0.0,
        Easing::EaseInOut,
        true,
        ScHarnessPose::identity(),
        &[(
            1.0,
            ScHarnessPose {
                sy: 1.13,
                ..ScHarnessPose::identity()
            },
        )],
    )
}

fn motion_shadow() -> Keyframes {
    Keyframes::new(
        4.0,
        0.0,
        Easing::EaseInOut,
        false,
        pose_opacity(0.25),
        &[(
            0.5,
            ScHarnessPose {
                sx: 0.8,
                opacity: 0.3,
                ..ScHarnessPose::identity()
            },
        )],
    )
}

fn motion_twinkle() -> Keyframes {
    Keyframes::new(
        1.3,
        0.0,
        Easing::Steps2,
        false,
        ScHarnessPose::identity(),
        &[(0.5, pose_opacity(0.25))],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_balanced_groups(frame: &ScHarnessFrame) {
        let mut depth: i32 = 0;
        for cmd in &frame.commands {
            match cmd {
                ScHarnessDrawCmd::PushGroup { .. } => depth += 1,
                ScHarnessDrawCmd::PopGroup => {
                    depth -= 1;
                    assert!(depth >= 0, "PopGroup without matching PushGroup");
                }
                _ => {}
            }
        }
        assert_eq!(depth, 0, "Unclosed PushGroup in frame");
    }

    #[test]
    fn kind_and_color_mapping() {
        assert_eq!(
            sc_harness_kind_for_id("claude-code".into()),
            Some(ScHarnessKind::Robot)
        );
        assert_eq!(
            sc_harness_kind_for_id("codex".into()),
            Some(ScHarnessKind::Comet)
        );
        assert_eq!(
            sc_harness_kind_for_id("antigravity".into()),
            Some(ScHarnessKind::Jet)
        );
        assert_eq!(sc_harness_kind_for_id("unknown".into()), None);

        assert_eq!(sc_harness_color_rgb(ScHarnessKind::Robot), 0xF2A97E);
        assert_eq!(sc_harness_color_rgb(ScHarnessKind::Comet), 0xB09AEF);
        assert_eq!(sc_harness_color_rgb(ScHarnessKind::Jet), 0x78BFDE);
    }

    #[test]
    fn is_working_matches_persona_states() {
        assert!(sc_harness_is_working(ScCharacterState::Working));
        assert!(sc_harness_is_working(ScCharacterState::Thinking));
        assert!(sc_harness_is_working(ScCharacterState::Reading));
        assert!(sc_harness_is_working(ScCharacterState::Coding));
        assert!(sc_harness_is_working(ScCharacterState::Creating));
        assert!(!sc_harness_is_working(ScCharacterState::StaticState));
        assert!(!sc_harness_is_working(ScCharacterState::Idle));
        assert!(!sc_harness_is_working(ScCharacterState::NeedsYou));
    }

    #[test]
    fn easing_endpoints_and_steps() {
        assert!((Easing::Linear.apply(0.37) - 0.37).abs() < 1e-9);
        assert!(Easing::Ease.apply(0.0).abs() < 1e-6);
        assert!((Easing::Ease.apply(1.0) - 1.0).abs() < 1e-6);
        assert!((Easing::EaseInOut.apply(0.5) - 0.5).abs() < 1e-5);
        assert_eq!(Easing::Steps2.apply(0.0), 0.0);
        assert_eq!(Easing::Steps2.apply(0.49), 0.0);
        assert_eq!(Easing::Steps2.apply(0.5), 0.5);
        assert_eq!(Easing::Steps2.apply(0.99), 0.5);
    }

    #[test]
    fn keyframes_blink_alternate_and_negative_delay() {
        let blink = motion_blink();
        assert!((blink.pose_at(0.0).opacity - 1.0).abs() < 1e-6);
        assert!((blink.pose_at(6.0 * 0.44).opacity - 0.1).abs() < 1e-6);

        let flame = motion_flame();
        assert!((flame.pose_at(0.0).sy - 1.0).abs() < 1e-6);
        assert!((flame.pose_at(0.22).sy - 1.13).abs() < 1e-5);
        assert!((flame.pose_at(0.44).sy - 1.0).abs() < 1e-5);

        let leg_a = motion_leg();
        let leg_b = motion_leg_b();
        // leg_b is half a cycle out of phase with leg_a
        assert!((leg_a.pose_at(0.0).ty - 0.0).abs() < 1e-6);
        assert!((leg_b.pose_at(0.0).ty - (-3.0)).abs() < 1e-5);
    }

    #[test]
    fn all_characters_produce_balanced_frames_and_working_extras() {
        for kind in [
            ScHarnessKind::Robot,
            ScHarnessKind::Comet,
            ScHarnessKind::Jet,
        ] {
            let idle = sc_harness_character_frame(kind, false, 0.0);
            let work = sc_harness_character_frame(kind, true, 1.25);
            assert_eq!(idle.viewbox_size, 64.0);
            assert_eq!(idle.pivot_x, 32.0);
            assert_eq!(idle.pivot_y, 34.0);
            assert_balanced_groups(&idle);
            assert_balanced_groups(&work);
            assert!(
                work.commands.len() > idle.commands.len(),
                "{kind:?} working frame should include extra animated elements"
            );
        }
    }

    #[test]
    fn non_finite_time_defaults_to_zero() {
        let a = sc_harness_character_frame(ScHarnessKind::Robot, true, 0.0);
        let b = sc_harness_character_frame(ScHarnessKind::Robot, true, f64::NAN);
        assert_eq!(a, b);
    }
}
