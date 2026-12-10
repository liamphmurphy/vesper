//! Persona character CSS keyframe animator (`PersonaCharacterAnimator.swift`).
//!
//! Pure CSS cubic-bezier solver (Newton + bisection to 1e-9), the 18 character motion specs,
//! function-by-function transform list interpolation, and Y-down affine composition about a pivot.

use std::sync::Arc;

use crate::scenes::character::ScCharacterState;

/// CSS easing function used by persona character keyframes.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Enum)]
pub enum ScCharTiming {
    Linear,
    CubicBezier { x1: f64, y1: f64, x2: f64, y2: f64 },
}

impl ScCharTiming {
    /// CSS `ease`, the default for an animation that names none (`blink`).
    pub const EASE: Self = Self::CubicBezier {
        x1: 0.25,
        y1: 0.1,
        x2: 0.25,
        y2: 1.0,
    };

    pub const EASE_IN_OUT: Self = Self::CubicBezier {
        x1: 0.42,
        y1: 0.0,
        x2: 0.58,
        y2: 1.0,
    };
}

/// A CSS transform function from the character keyframes, in `px` and degrees of the 64×64 viewBox.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Enum)]
pub enum ScCharTransformFn {
    Translate { x: f64, y: f64 },
    Rotate { degrees: f64 },
    Scale { x: f64, y: f64 },
}

impl ScCharTransformFn {
    fn translate_x(v: f64) -> Self {
        Self::Translate { x: v, y: 0.0 }
    }
    fn translate_y(v: f64) -> Self {
        Self::Translate { x: 0.0, y: v }
    }
    fn scale_x(v: f64) -> Self {
        Self::Scale { x: v, y: 1.0 }
    }
    fn scale_y(v: f64) -> Self {
        Self::Scale { x: 1.0, y: v }
    }
    fn scale(v: f64) -> Self {
        Self::Scale { x: v, y: v }
    }

    /// The same function doing nothing: what CSS pads a shorter list (or `none`) with.
    fn identity(self) -> Self {
        match self {
            Self::Translate { .. } => Self::Translate { x: 0.0, y: 0.0 },
            Self::Rotate { .. } => Self::Rotate { degrees: 0.0 },
            Self::Scale { .. } => Self::Scale { x: 1.0, y: 1.0 },
        }
    }

    fn interpolated(self, other: Self, p: f64) -> Self {
        let mix = |a: f64, b: f64| a + (b - a) * p;
        match (self, other) {
            (Self::Translate { x: ax, y: ay }, Self::Translate { x: bx, y: by }) => {
                Self::Translate {
                    x: mix(ax, bx),
                    y: mix(ay, by),
                }
            }
            (Self::Rotate { degrees: a }, Self::Rotate { degrees: b }) => {
                Self::Rotate { degrees: mix(a, b) }
            }
            (Self::Scale { x: ax, y: ay }, Self::Scale { x: bx, y: by }) => Self::Scale {
                x: mix(ax, bx),
                y: mix(ay, by),
            },
            _ => {
                if p < 0.5 {
                    self
                } else {
                    other
                }
            }
        }
    }

    fn affine(self) -> ScCharAffine {
        match self {
            Self::Translate { x, y } => ScCharAffine::translation(x, y),
            Self::Rotate { degrees } => {
                let rad = degrees * std::f64::consts::PI / 180.0;
                let (s, c) = rad.sin_cos();
                ScCharAffine {
                    a: c,
                    b: s,
                    c: -s,
                    d: c,
                    tx: 0.0,
                    ty: 0.0,
                }
            }
            Self::Scale { x, y } => ScCharAffine {
                a: x,
                b: 0.0,
                c: 0.0,
                d: y,
                tx: 0.0,
                ty: 0.0,
            },
        }
    }
}

/// One `@keyframes` stop.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ScCharKeyframe {
    pub offset: f64,
    pub transform: Vec<ScCharTransformFn>,
    pub opacity: Option<f64>,
}

/// A motion's CSS animation specification.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ScCharMotionSpec {
    pub duration: f64,
    pub timing: ScCharTiming,
    pub keyframes: Vec<ScCharKeyframe>,
}

/// Sampled transform list and optional opacity at a point in an animation cycle.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ScCharSample {
    pub transform: Vec<ScCharTransformFn>,
    pub opacity: Option<f64>,
}

/// 2D affine matrix in CoreGraphics row-vector layout (`x' = a*x + c*y + tx`, `y' = b*x + d*y + ty`).
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ScCharAffine {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub tx: f64,
    pub ty: f64,
}

impl ScCharAffine {
    fn translation(tx: f64, ty: f64) -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            tx,
            ty,
        }
    }

    /// CoreGraphics `self.concatenating(other)` (`self` applies first, then `other`).
    fn concatenating(self, other: Self) -> Self {
        Self {
            a: self.a * other.a + self.b * other.c,
            b: self.a * other.b + self.b * other.d,
            c: self.c * other.a + self.d * other.c,
            d: self.c * other.b + self.d * other.d,
            tx: self.tx * other.a + self.ty * other.c + other.tx,
            ty: self.tx * other.b + self.ty * other.d + other.ty,
        }
    }
}

// MARK: - Exports

/// The eased output progress for input progress `x` in `0..=1`.
#[uniffi::export]
pub fn sc_char_timing_value(timing: ScCharTiming, x: f64) -> f64 {
    match timing {
        ScCharTiming::Linear => x,
        ScCharTiming::CubicBezier { x1, y1, x2, y2 } => {
            if x <= 0.0 {
                return 0.0;
            }
            if x >= 1.0 {
                return 1.0;
            }
            let s = solve_bezier(x, x1, x2);
            eval_bezier(s, y1, y2)
        }
    }
}

/// One coordinate of a unit cubic Bézier through (0,0) and (1,1) at parameter `s`.
fn eval_bezier(s: f64, p1: f64, p2: f64) -> f64 {
    let u = 1.0 - s;
    3.0 * u * u * s * p1 + 3.0 * u * s * s * p2 + s * s * s
}

/// The parameter where the curve's x is `x`: Newton's method, falling back to bisection where
/// the slope flattens. CSS requires x1 and x2 in 0...1, so x(s) is monotonic and the root unique.
fn solve_bezier(x: f64, x1: f64, x2: f64) -> f64 {
    let epsilon = 1e-9;
    let mut s = x;
    for _ in 0..8 {
        let err = eval_bezier(s, x1, x2) - x;
        if err.abs() < epsilon {
            return s;
        }
        let u = 1.0 - s;
        let slope = 3.0 * u * u * x1 + 6.0 * u * s * (x2 - x1) + 3.0 * s * s * (1.0 - x2);
        if slope.abs() < 1e-6 {
            break;
        }
        s -= err / slope;
    }
    let mut lo = 0.0;
    let mut hi = 1.0;
    s = x;
    while hi - lo > epsilon {
        if eval_bezier(s, x1, x2) < x {
            lo = s;
        } else {
            hi = s;
        }
        s = (lo + hi) / 2.0;
    }
    s
}

/// Returns the keyframe spec for a `CharacterMotion` raw value (`None` for `"none"` or unknown).
#[uniffi::export]
pub fn sc_char_motion_spec(motion_raw: String) -> Option<ScCharMotionSpec> {
    use ScCharTransformFn as F;

    let k = |offsets: &[f64], t: &[F], opacity: Option<f64>| -> Vec<ScCharKeyframe> {
        offsets
            .iter()
            .map(|&offset| ScCharKeyframe {
                offset,
                transform: t.to_vec(),
                opacity,
            })
            .collect()
    };
    let spec = |duration: f64,
                timing: ScCharTiming,
                stops: Vec<Vec<ScCharKeyframe>>|
     -> ScCharMotionSpec {
        let mut keyframes: Vec<ScCharKeyframe> = stops.into_iter().flatten().collect();
        keyframes.sort_by(|a, b| a.offset.total_cmp(&b.offset));
        ScCharMotionSpec {
            duration,
            timing,
            keyframes,
        }
    };

    match motion_raw.as_str() {
        "none" => None,
        "breathe" => Some(spec(
            4.2,
            ScCharTiming::EASE_IN_OUT,
            vec![k(&[0.5], &[F::translate_y(-1.2), F::scale_y(1.02)], None)],
        )),
        "float" => Some(spec(
            3.8,
            ScCharTiming::EASE_IN_OUT,
            vec![k(
                &[0.5],
                &[F::translate_y(-3.0), F::Rotate { degrees: 1.5 }],
                None,
            )],
        )),
        "blink" => Some(spec(
            5.5,
            ScCharTiming::EASE,
            vec![
                k(&[0.0, 0.44, 0.48, 1.0], &[F::scale_y(1.0)], Some(1.0)),
                k(&[0.46], &[F::scale_y(0.12)], Some(0.25)),
            ],
        )),
        "glance" => Some(spec(
            2.6,
            ScCharTiming::EASE_IN_OUT,
            vec![
                k(&[0.0, 1.0], &[F::translate_x(0.0)], None),
                k(&[0.25], &[F::translate_x(-2.0)], None),
                k(&[0.7], &[F::translate_x(2.0)], None),
            ],
        )),
        "tilt" => Some(spec(
            3.2,
            ScCharTiming::EASE_IN_OUT,
            vec![
                k(&[0.0, 1.0], &[F::Rotate { degrees: 0.0 }], None),
                k(
                    &[0.4, 0.6],
                    &[F::Rotate { degrees: -7.0 }, F::translate_y(-1.0)],
                    None,
                ),
            ],
        )),
        "nod" => Some(spec(
            1.8,
            ScCharTiming::EASE_IN_OUT,
            vec![
                k(
                    &[0.0, 1.0],
                    &[F::translate_y(0.0), F::Rotate { degrees: 0.0 }],
                    None,
                ),
                k(
                    &[0.35],
                    &[F::translate_y(1.8), F::Rotate { degrees: 4.0 }],
                    None,
                ),
                k(
                    &[0.65],
                    &[F::translate_y(-0.5), F::Rotate { degrees: -1.0 }],
                    None,
                ),
            ],
        )),
        "sway" => Some(spec(
            3.4,
            ScCharTiming::EASE_IN_OUT,
            vec![
                k(&[0.0, 1.0], &[F::Rotate { degrees: 0.0 }], None),
                k(&[0.35], &[F::Rotate { degrees: -4.0 }], None),
                k(&[0.75], &[F::Rotate { degrees: 4.0 }], None),
            ],
        )),
        "wag" => Some(spec(
            2.4,
            ScCharTiming::EASE_IN_OUT,
            vec![
                k(&[0.0, 1.0], &[F::Rotate { degrees: -6.0 }], None),
                k(&[0.5], &[F::Rotate { degrees: 8.0 }], None),
            ],
        )),
        "wag-fast" => Some(spec(
            0.65,
            ScCharTiming::EASE_IN_OUT,
            vec![
                k(&[0.0, 1.0], &[F::Rotate { degrees: -14.0 }], None),
                k(&[0.5], &[F::Rotate { degrees: 16.0 }], None),
            ],
        )),
        "tap" => Some(spec(
            0.7,
            ScCharTiming::EASE_IN_OUT,
            vec![
                k(
                    &[0.25, 0.75],
                    &[F::translate_y(-2.0), F::Rotate { degrees: -2.0 }],
                    None,
                ),
                k(
                    &[0.5],
                    &[F::translate_y(0.0), F::Rotate { degrees: 2.0 }],
                    None,
                ),
            ],
        )),
        "type" => Some(spec(
            0.42,
            ScCharTiming::EASE_IN_OUT,
            vec![
                k(&[0.0, 1.0], &[F::translate_y(0.0)], None),
                k(
                    &[0.25],
                    &[F::translate_y(-1.6), F::Rotate { degrees: -1.5 }],
                    None,
                ),
                k(
                    &[0.75],
                    &[F::translate_y(-1.2), F::Rotate { degrees: 1.5 }],
                    None,
                ),
            ],
        )),
        "bounce" => Some(spec(
            0.95,
            ScCharTiming::EASE_IN_OUT,
            vec![
                k(&[0.0, 1.0], &[F::translate_y(0.0), F::scale(1.0)], None),
                k(&[0.45], &[F::translate_y(-3.5), F::scale(1.03)], None),
            ],
        )),
        "wave" => Some(spec(
            1.1,
            ScCharTiming::EASE_IN_OUT,
            vec![
                k(&[0.0, 1.0], &[F::Rotate { degrees: 0.0 }], None),
                k(&[0.25], &[F::Rotate { degrees: -14.0 }], None),
                k(&[0.65], &[F::Rotate { degrees: 10.0 }], None),
            ],
        )),
        "scan" => Some(spec(
            1.7,
            ScCharTiming::EASE_IN_OUT,
            vec![
                k(&[0.0, 1.0], &[F::translate_x(-2.5)], None),
                k(&[0.5], &[F::translate_x(2.5)], None),
            ],
        )),
        "orbit" => Some(spec(
            2.4,
            ScCharTiming::Linear,
            vec![k(&[1.0], &[F::Rotate { degrees: 360.0 }], None)],
        )),
        "spark" => Some(spec(
            1.2,
            ScCharTiming::EASE_IN_OUT,
            vec![
                k(&[0.0, 1.0], &[F::scale(1.0)], Some(1.0)),
                k(
                    &[0.5],
                    &[F::scale(0.75), F::Rotate { degrees: 15.0 }],
                    Some(0.35),
                ),
            ],
        )),
        "pulse" => Some(spec(
            1.8,
            ScCharTiming::EASE_IN_OUT,
            vec![
                k(&[0.0, 1.0], &[F::scale(1.0)], Some(1.0)),
                k(&[0.5], &[F::scale(1.07)], Some(0.65)),
            ],
        )),
        "shadow" => Some(spec(
            4.2,
            ScCharTiming::EASE_IN_OUT,
            vec![k(&[0.5], &[F::scale_x(0.84)], Some(0.3))],
        )),
        _ => None,
    }
}

fn normalize_char_stops(
    keyframes: Vec<ScCharKeyframe>,
    underlying_opacity: f64,
) -> Vec<ScCharKeyframe> {
    let fades = keyframes.iter().any(|k| k.opacity.is_some());
    let needs_start = keyframes.first().map(|k| k.offset) != Some(0.0);
    let needs_end = keyframes.last().map(|k| k.offset) != Some(1.0);
    let mut stops =
        Vec::with_capacity(keyframes.len() + usize::from(needs_start) + usize::from(needs_end));
    if needs_start {
        stops.push(ScCharKeyframe {
            offset: 0.0,
            transform: Vec::new(),
            opacity: fades.then_some(underlying_opacity),
        });
    }
    stops.extend(keyframes);
    if needs_end {
        stops.push(ScCharKeyframe {
            offset: 1.0,
            transform: Vec::new(),
            opacity: fades.then_some(underlying_opacity),
        });
    }
    stops
}

fn find_char_stop_bracket(
    stops: &[ScCharKeyframe],
    progress: f64,
) -> (&ScCharKeyframe, &ScCharKeyframe, f64) {
    let mut i = 0usize;
    while i + 2 < stops.len() && stops[i + 1].offset <= progress {
        i += 1;
    }
    let a = &stops[i];
    let b = &stops[i + 1];
    let span = b.offset - a.offset;
    let local = if span > 0.0 {
        ((progress - a.offset) / span).clamp(0.0, 1.0)
    } else {
        1.0
    };
    (a, b, local)
}

/// Samples a motion spec at `progress` (`0..<1`) of an iteration.
/// `underlying_opacity` is the element's `opacity` attribute, which an implicit stop holds.
#[uniffi::export]
pub fn sc_char_sample_motion(
    spec: ScCharMotionSpec,
    progress: f64,
    underlying_opacity: f64,
) -> ScCharSample {
    let stops = normalize_char_stops(spec.keyframes, underlying_opacity);
    let (a, b, local) = find_char_stop_bracket(&stops, progress);
    let p = sc_char_timing_value(spec.timing, local);
    let len = a.transform.len().max(b.transform.len());
    let transform = (0..len)
        .map(|idx| {
            let from = if idx < a.transform.len() {
                a.transform[idx]
            } else {
                b.transform[idx].identity()
            };
            let to = if idx < b.transform.len() {
                b.transform[idx]
            } else {
                a.transform[idx].identity()
            };
            from.interpolated(to, p)
        })
        .collect();
    let opacity = match (a.opacity, b.opacity) {
        (Some(oa), Some(ob)) => Some(oa + (ob - oa) * p),
        _ => None,
    };
    ScCharSample { transform, opacity }
}

/// Composes a CSS transform list about `(origin_x, origin_y)` in CoreGraphics Y-down affine form.
#[uniffi::export]
pub fn sc_char_transform_affine(
    list: Vec<ScCharTransformFn>,
    origin_x: f64,
    origin_y: f64,
) -> ScCharAffine {
    let mut m = ScCharAffine::translation(-origin_x, -origin_y);
    for f in list.into_iter().rev() {
        m = m.concatenating(f.affine());
    }
    m.concatenating(ScCharAffine::translation(origin_x, origin_y))
}

/// Input specification for one animated element in a compiled persona character rig.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ScCharPartSpec {
    pub state: ScCharacterState,
    pub path: String,
    pub spec: ScCharMotionSpec,
    pub origin_x: f64,
    pub origin_y: f64,
    pub delay: f64,
    pub duration: f64,
    pub underlying_opacity: f64,
}

/// Evaluated transform and opacity override for one animated element on a single frame.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ScCharPartPose {
    pub path: String,
    pub affine: ScCharAffine,
    pub opacity: Option<f64>,
}

struct CompiledCharPart {
    path: String,
    timing: ScCharTiming,
    stops: Vec<ScCharKeyframe>,
    origin_x: f64,
    origin_y: f64,
    delay: f64,
    duration: f64,
}

impl CompiledCharPart {
    fn evaluate(&self, t: f64) -> Option<ScCharPartPose> {
        let local_t = t - self.delay;
        if local_t < 0.0 || self.duration <= 0.0 {
            return None;
        }
        let progress = (local_t / self.duration) % 1.0;
        let (a, b, local) = find_char_stop_bracket(&self.stops, progress);
        let p = sc_char_timing_value(self.timing, local);
        let len = a.transform.len().max(b.transform.len());
        let mut m = ScCharAffine::translation(-self.origin_x, -self.origin_y);
        for idx in (0..len).rev() {
            let from = if idx < a.transform.len() {
                a.transform[idx]
            } else {
                b.transform[idx].identity()
            };
            let to = if idx < b.transform.len() {
                b.transform[idx]
            } else {
                a.transform[idx].identity()
            };
            m = m.concatenating(from.interpolated(to, p).affine());
        }
        let affine = m.concatenating(ScCharAffine::translation(self.origin_x, self.origin_y));
        let opacity = match (a.opacity, b.opacity) {
            (Some(oa), Some(ob)) => Some(oa + (ob - oa) * p),
            _ => None,
        };
        Some(ScCharPartPose {
            path: self.path.clone(),
            affine,
            opacity,
        })
    }
}

/// Pre-compiled evaluator for all animated parts of a `PersonaCharacterRig`.
/// Built once per rig and called once per display-link frame across FFI.
#[derive(uniffi::Object)]
pub struct ScCharRigEvaluator {
    plans: Vec<(ScCharacterState, Vec<CompiledCharPart>)>,
}

#[uniffi::export]
impl ScCharRigEvaluator {
    #[uniffi::constructor]
    pub fn new(parts: Vec<ScCharPartSpec>) -> Arc<Self> {
        let mut plans: Vec<(ScCharacterState, Vec<CompiledCharPart>)> = Vec::new();
        for part in parts {
            let compiled = CompiledCharPart {
                path: part.path,
                timing: part.spec.timing,
                stops: normalize_char_stops(part.spec.keyframes, part.underlying_opacity),
                origin_x: part.origin_x,
                origin_y: part.origin_y,
                delay: part.delay,
                duration: part.duration,
            };
            if let Some((_, list)) = plans.iter_mut().find(|(s, _)| *s == part.state) {
                list.push(compiled);
            } else {
                plans.push((part.state, vec![compiled]));
            }
        }
        Arc::new(Self { plans })
    }

    pub fn evaluate_frame(&self, state: ScCharacterState, t: f64) -> Vec<ScCharPartPose> {
        let Some((_, parts)) = self.plans.iter().find(|(s, _)| *s == state) else {
            return Vec::new();
        };
        parts.iter().filter_map(|part| part.evaluate(t)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scenes::character::{ScCharacterState, render_persona_character_html};

    const ACCURACY: f64 = 1e-9;

    const ALL_MOTIONS: &[&str] = &[
        "none", "breathe", "float", "blink", "glance", "tilt", "nod", "sway", "wag", "wag-fast",
        "tap", "type", "bounce", "wave", "scan", "orbit", "spark", "pulse", "shadow",
    ];

    const MINIMAL_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="4" height="4"/></svg>"#;

    fn apply_point(m: ScCharAffine, x: f64, y: f64) -> (f64, f64) {
        (m.a * x + m.c * y + m.tx, m.b * x + m.d * y + m.ty)
    }

    fn assert_transform(got: &[ScCharTransformFn], want: &[ScCharTransformFn]) {
        assert_eq!(got.len(), want.len(), "{got:?} vs {want:?}");
        for (g, w) in got.iter().zip(want.iter()) {
            match (g, w) {
                (
                    ScCharTransformFn::Translate { x: gx, y: gy },
                    ScCharTransformFn::Translate { x: wx, y: wy },
                )
                | (
                    ScCharTransformFn::Scale { x: gx, y: gy },
                    ScCharTransformFn::Scale { x: wx, y: wy },
                ) => {
                    assert!((gx - wx).abs() < 1e-6, "{got:?} vs {want:?}");
                    assert!((gy - wy).abs() < 1e-6, "{got:?} vs {want:?}");
                }
                (
                    ScCharTransformFn::Rotate { degrees: ga },
                    ScCharTransformFn::Rotate { degrees: wa },
                ) => {
                    assert!((ga - wa).abs() < 1e-6, "{got:?} vs {want:?}");
                }
                _ => panic!("mismatched transform kind: {got:?} vs {want:?}"),
            }
        }
    }

    fn assert_point(got: (f64, f64), want: (f64, f64)) {
        assert!((got.0 - want.0).abs() < 1e-6, "{got:?} vs {want:?}");
        assert!((got.1 - want.1).abs() < 1e-6, "{got:?} vs {want:?}");
    }

    #[test]
    fn cubic_bezier_matches_css_easing_curves() {
        let ease = [
            (0.1, 0.09479630571604324),
            (0.25, 0.40851059135539586),
            (0.5, 0.802403387584857),
            (0.75, 0.9604589783489741),
            (0.9, 0.9943164774845563),
        ];
        let ease_in_out = [
            (0.1, 0.019722453548311196),
            (0.25, 0.1291619310473198),
            (0.5, 0.5),
            (0.75, 0.8708380689526802),
            (0.9, 0.9802775464516889),
        ];
        for (x, y) in ease {
            let got = sc_char_timing_value(ScCharTiming::EASE, x);
            assert!((got - y).abs() < 1e-7, "ease({x}) = {got}, want {y}");
        }
        for (x, y) in ease_in_out {
            let got = sc_char_timing_value(ScCharTiming::EASE_IN_OUT, x);
            assert!((got - y).abs() < 1e-7, "ease-in-out({x}) = {got}, want {y}");
        }
        for f in [
            ScCharTiming::EASE,
            ScCharTiming::EASE_IN_OUT,
            ScCharTiming::Linear,
        ] {
            assert_eq!(sc_char_timing_value(f, 0.0), 0.0);
            assert_eq!(sc_char_timing_value(f, 1.0), 1.0);
        }
        assert_eq!(sc_char_timing_value(ScCharTiming::Linear, 0.37), 0.37);
    }

    #[test]
    fn every_motion_has_a_keyframe_table_matching_the_css() {
        let html = render_persona_character_html(
            MINIMAL_SVG.into(),
            "#000000".into(),
            ScCharacterState::Idle,
            false,
            false,
        )
        .unwrap();
        for &motion in ALL_MOTIONS {
            let Some(spec) = sc_char_motion_spec(motion.into()) else {
                assert_eq!(motion, "none");
                continue;
            };
            assert!(
                html.contains(&format!("@keyframes pc-{motion} ")),
                "{motion} has CSS"
            );
            let offsets: Vec<f64> = spec.keyframes.iter().map(|k| k.offset).collect();
            let mut sorted = offsets.clone();
            sorted.sort_by(|a, b| a.total_cmp(b));
            assert_eq!(offsets, sorted, "{motion} stops in order");
            assert!(offsets.iter().all(|o| (0.0..=1.0).contains(o)));
        }
        assert_eq!(
            sc_char_motion_spec("blink".into()).unwrap().timing,
            ScCharTiming::EASE
        );
        assert_eq!(
            sc_char_motion_spec("orbit".into()).unwrap().timing,
            ScCharTiming::Linear
        );
        assert_eq!(
            sc_char_motion_spec("wag-fast".into()).unwrap().duration,
            0.65
        );
    }

    #[test]
    fn adjacent_stops_interpolate_function_by_function() {
        for &motion in ALL_MOTIONS {
            let Some(spec) = sc_char_motion_spec(motion.into()) else {
                continue;
            };
            let mut stops: Vec<Vec<ScCharTransformFn>> =
                spec.keyframes.into_iter().map(|k| k.transform).collect();
            stops.insert(0, Vec::new());
            stops.push(Vec::new());
            for w in stops.windows(2) {
                let (a, b) = (&w[0], &w[1]);
                for i in 0..a.len().min(b.len()) {
                    assert_eq!(a[i].identity(), b[i].identity(), "{motion}: {a:?} -> {b:?}");
                }
            }
        }
    }

    #[test]
    fn samples_between_stops_with_the_motions_easing() {
        use ScCharTransformFn as F;

        let breathe = sc_char_motion_spec("breathe".into()).unwrap();
        assert_transform(
            &sc_char_sample_motion(breathe.clone(), 0.25, 1.0).transform,
            &[F::translate_y(-0.6), F::scale_y(1.01)],
        );
        let breathe_half = sc_char_sample_motion(breathe, 0.5, 1.0);
        assert_transform(
            &breathe_half.transform,
            &[F::translate_y(-1.2), F::scale_y(1.02)],
        );
        assert_eq!(breathe_half.opacity, None);

        let blink = sc_char_motion_spec("blink".into()).unwrap();
        let shut = sc_char_sample_motion(blink.clone(), 0.46, 1.0);
        assert_transform(&shut.transform, &[F::scale_y(0.12)]);
        assert!((shut.opacity.unwrap() - 0.25).abs() < ACCURACY);

        let closing = sc_char_sample_motion(blink.clone(), 0.45, 1.0);
        let e = sc_char_timing_value(ScCharTiming::EASE, 0.5);
        assert_transform(&closing.transform, &[F::scale_y(1.0 - 0.88 * e)]);
        assert!((closing.opacity.unwrap() - (1.0 - 0.75 * e)).abs() < ACCURACY);
        assert_transform(
            &sc_char_sample_motion(blink, 0.2, 1.0).transform,
            &[F::scale_y(1.0)],
        );

        let orbit = sc_char_motion_spec("orbit".into()).unwrap();
        assert_transform(
            &sc_char_sample_motion(orbit, 0.25, 1.0).transform,
            &[F::Rotate { degrees: 90.0 }],
        );

        let tap = sc_char_motion_spec("tap".into()).unwrap();
        assert_transform(
            &sc_char_sample_motion(tap.clone(), 0.125, 1.0).transform,
            &[F::translate_y(-1.0), F::Rotate { degrees: -1.0 }],
        );
        assert_transform(
            &sc_char_sample_motion(tap, 0.625, 1.0).transform,
            &[F::translate_y(-1.0), F::Rotate { degrees: 0.0 }],
        );

        let type_spec = sc_char_motion_spec("type".into()).unwrap();
        assert_transform(
            &sc_char_sample_motion(type_spec, 0.125, 1.0).transform,
            &[F::translate_y(-0.8), F::Rotate { degrees: -0.75 }],
        );

        let tilt = sc_char_motion_spec("tilt".into()).unwrap();
        assert_transform(
            &sc_char_sample_motion(tilt, 0.5, 1.0).transform,
            &[F::Rotate { degrees: -7.0 }, F::translate_y(-1.0)],
        );

        let shadow = sc_char_motion_spec("shadow".into()).unwrap();
        let quarter = sc_char_sample_motion(shadow.clone(), 0.25, 0.22);
        assert_transform(&quarter.transform, &[F::scale_x(0.92)]);
        assert!((quarter.opacity.unwrap() - 0.26).abs() < ACCURACY);
        assert!(
            (sc_char_sample_motion(shadow, 0.0, 0.22).opacity.unwrap() - 0.22).abs() < ACCURACY
        );
    }

    #[test]
    fn transform_lists_compose_about_the_origin_in_css_order() {
        use ScCharTransformFn as F;
        let (ox, oy) = (32.0, 34.0);

        let turn = sc_char_transform_affine(vec![F::Rotate { degrees: 90.0 }], ox, oy);
        assert_point(apply_point(turn, 42.0, 34.0), (32.0, 44.0));

        let tilt = sc_char_transform_affine(
            vec![F::Rotate { degrees: 90.0 }, F::translate_y(-2.0)],
            ox,
            oy,
        );
        assert_point(apply_point(tilt, ox, oy), (34.0, 34.0));

        let nod = sc_char_transform_affine(
            vec![F::translate_y(-2.0), F::Rotate { degrees: 90.0 }],
            ox,
            oy,
        );
        assert_point(apply_point(nod, ox, oy), (32.0, 32.0));

        let shrink = sc_char_transform_affine(vec![F::scale(0.5)], ox, oy);
        assert_point(apply_point(shrink, 40.0, 34.0), (36.0, 34.0));
    }

    #[test]
    fn compiled_rig_evaluator_matches_individual_sampling_and_affine() {
        let wave = sc_char_motion_spec("wave".into()).unwrap();
        let shadow = sc_char_motion_spec("shadow".into()).unwrap();
        let evaluator = ScCharRigEvaluator::new(vec![
            ScCharPartSpec {
                state: ScCharacterState::Idle,
                path: "0/1".into(),
                spec: wave.clone(),
                origin_x: 32.0,
                origin_y: 34.0,
                delay: 0.1,
                duration: wave.duration,
                underlying_opacity: 1.0,
            },
            ScCharPartSpec {
                state: ScCharacterState::Idle,
                path: "0/2".into(),
                spec: shadow.clone(),
                origin_x: 32.0,
                origin_y: 50.0,
                delay: -0.5,
                duration: shadow.duration,
                underlying_opacity: 0.4,
            },
        ]);

        // Before positive delay on 0/1, only 0/2 evaluates.
        let early = evaluator.evaluate_frame(ScCharacterState::Idle, 0.05);
        assert_eq!(early.len(), 1);
        assert_eq!(early[0].path, "0/2");

        // After delay, both match sc_char_sample_motion + sc_char_transform_affine.
        for t in [0.25, 1.37, 3.8] {
            let poses = evaluator.evaluate_frame(ScCharacterState::Idle, t);
            assert_eq!(poses.len(), 2);

            let p1 = ((t - 0.1) / wave.duration) % 1.0;
            let s1 = sc_char_sample_motion(wave.clone(), p1, 1.0);
            let a1 = sc_char_transform_affine(s1.transform, 32.0, 34.0);
            assert_eq!(poses[0].path, "0/1");
            assert_eq!(poses[0].affine, a1);
            assert_eq!(poses[0].opacity, s1.opacity);

            let p2 = ((t + 0.5) / shadow.duration) % 1.0;
            let s2 = sc_char_sample_motion(shadow.clone(), p2, 0.4);
            let a2 = sc_char_transform_affine(s2.transform, 32.0, 50.0);
            assert_eq!(poses[1].path, "0/2");
            assert_eq!(poses[1].affine, a2);
            assert_eq!(poses[1].opacity, s2.opacity);
        }
    }
}
