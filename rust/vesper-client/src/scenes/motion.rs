//! Motion primitives and activity scene transitioner (`MotionPrimitives.swift`).
//!
//! Pure CSS easing evaluation, per-channel keyframe interpolation, animation phase computation,
//! and the activity-scene hold/crossfade/wind-down state machine.

use std::sync::Arc;

use crate::scenes::catalog::{
    ScAnimation, ScColorToken, ScDirection, ScEasing, ScFillMode, ScKeyframe, ScTransform,
};
use crate::scenes::character::format_js_number;
use crate::shell::nav::theme_tokens::ShNavRgba;

/// `--motion-ease: cubic-bezier(0.16, 1, 0.3, 1)` in `globals.css`.
const MOTION_EASE: ScEasing = ScEasing::CubicBezier {
    x1: 0.16,
    y1: 1.0,
    x2: 0.3,
    y2: 1.0,
};

/// Minimum time a scene stays visible before switching (`HOLD_MS = 800`).
pub const HOLD_DURATION: f64 = 0.8;
/// Crossfade duration between outgoing and incoming scenes (`FADE_MS = 240`).
pub const FADE_DURATION: f64 = 0.24;
/// Duration to coast virtual animation rate linearly to 0 when stopping (`WIND_DOWN_MS = 600`).
pub const WIND_DOWN_DURATION: f64 = 0.6;

/// Full animated property state resolved for a scene node at a point in time.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ScMotionPose {
    pub tx: f64,
    pub ty: f64,
    pub rot: f64,
    pub sx: f64,
    pub sy: f64,
    pub opacity: f64,
    pub dash_offset: f64,
    pub blur: f64,
    pub fill_override: Option<ShNavRgba>,
}

impl ScMotionPose {
    pub fn transform(self) -> ScTransform {
        ScTransform {
            tx: self.tx,
            ty: self.ty,
            rot: self.rot,
            sx: self.sx,
            sy: self.sy,
        }
    }
}

/// Resolved sRGB color palette for scene rendering, mirroring `ActivityScenePalette`.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ScScenePalette {
    pub accent: ShNavRgba,
    pub state_done: ShNavRgba,
    pub state_progress: ShNavRgba,
    pub text: ShNavRgba,
    pub text_tertiary: ShNavRgba,
    pub surface: ShNavRgba,
    pub surface_raised: ShNavRgba,
    pub surface_sunken: ShNavRgba,
    pub border_subtle: ShNavRgba,
    pub border_strong: ShNavRgba,
}

impl ScScenePalette {
    pub fn resolve(self, token: ScColorToken) -> ShNavRgba {
        match token {
            ScColorToken::Accent => self.accent,
            ScColorToken::StateDone => self.state_done,
            ScColorToken::StateProgress => self.state_progress,
            ScColorToken::Text => self.text,
            ScColorToken::TextTertiary => self.text_tertiary,
            ScColorToken::Surface => self.surface,
            ScColorToken::SurfaceRaised => self.surface_raised,
            ScColorToken::SurfaceSunken => self.surface_sunken,
            ScColorToken::BorderSubtle => self.border_subtle,
            ScColorToken::BorderStrong => self.border_strong,
        }
    }
}

/// Pure state of `ActivitySceneTransitioner` (`hold = 0.8s`, `fade = 0.24s`, `wind_down = 0.6s`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ScTransitionerState {
    pub current: String,
    pub previous: Option<String>,
    pub pending: Option<String>,
    pub shown_at: f64,
    pub fade_started_at: Option<f64>,
    pub current_clock: f64,
    pub previous_clock: f64,
    pub is_stopping: bool,
    pub wind_down_started_at: Option<f64>,
    pub last_tick_at: f64,
}

// MARK: - Easing & Transform Exports

/// Normalized CSS timing function string for parity checks against `protocol/activity-scenes/fixtures.json`.
#[uniffi::export]
pub fn sc_motion_easing_css_name(easing: ScEasing) -> String {
    match easing {
        ScEasing::Linear => "linear".into(),
        ScEasing::Ease => "ease".into(),
        ScEasing::EaseIn => "ease-in".into(),
        ScEasing::EaseOut => "ease-out".into(),
        ScEasing::EaseInOut => "ease-in-out".into(),
        ScEasing::CubicBezier { x1, y1, x2, y2 } => format!(
            "cubic-bezier({}, {}, {}, {})",
            format_js_number(x1),
            format_js_number(y1),
            format_js_number(x2),
            format_js_number(y2)
        ),
        ScEasing::Steps { count } => format!("steps({count})"),
    }
}

/// Evaluates a CSS timing function at normalized time `raw_x` (clamped to `0..=1`).
#[uniffi::export]
pub fn sc_motion_easing_apply(easing: ScEasing, raw_x: f64) -> f64 {
    let x = raw_x.clamp(0.0, 1.0);
    match easing {
        ScEasing::Linear => x,
        ScEasing::Ease => cubic_bezier(0.25, 0.1, 0.25, 1.0, x),
        ScEasing::EaseIn => cubic_bezier(0.42, 0.0, 1.0, 1.0, x),
        ScEasing::EaseOut => cubic_bezier(0.0, 0.0, 0.58, 1.0, x),
        ScEasing::EaseInOut => cubic_bezier(0.42, 0.0, 0.58, 1.0, x),
        ScEasing::CubicBezier { x1, y1, x2, y2 } => cubic_bezier(x1, y1, x2, y2, x),
        ScEasing::Steps { count } => {
            if count <= 0 {
                return x;
            }
            if x >= 1.0 {
                return 1.0;
            }
            let c = count as f64;
            (x * c).floor() / c
        }
    }
}

/// CSS `cubic-bezier(x1, y1, x2, y2)` solved for `y` at normalized time `x`.
fn cubic_bezier(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let sample = |a: f64, b: f64, s: f64| {
        let inv = 1.0 - s;
        3.0 * a * s * inv * inv + 3.0 * b * s * s * inv + s * s * s
    };
    let mut lo = 0.0;
    let mut hi = 1.0;
    let mut s = x;
    for _ in 0..24 {
        s = (lo + hi) * 0.5;
        if sample(x1, x2, s) < x {
            lo = s;
        } else {
            hi = s;
        }
    }
    sample(y1, y2, s)
}

/// Linearly interpolates two `ScTransform` values by factor `f`.
#[uniffi::export]
pub fn sc_motion_transform_mix(a: ScTransform, b: ScTransform, f: f64) -> ScTransform {
    ScTransform {
        tx: a.tx + (b.tx - a.tx) * f,
        ty: a.ty + (b.ty - a.ty) * f,
        rot: a.rot + (b.rot - a.rot) * f,
        sx: a.sx + (b.sx - a.sx) * f,
        sy: a.sy + (b.sy - a.sy) * f,
    }
}

/// Sorted unique keyframe stops in CSS percentage (`0...100`) for parity assertions.
#[uniffi::export]
pub fn sc_motion_keyframe_stops_percent(keyframes: Vec<ScKeyframe>) -> Vec<f64> {
    let mut seen: Vec<f64> = Vec::new();
    for k in &keyframes {
        let pct = (k.offset * 100.0 * 1000.0).round() / 1000.0;
        if !seen.iter().any(|&v| (v - pct).abs() < 1e-6) {
            seen.push(pct);
        }
    }
    seen.sort_by(|a, b| a.total_cmp(b));
    seen
}

/// Normalized `0...1` progress inside the keyframe timeline at virtual clock `t`,
/// or `None` when inactive during positive delay.
#[uniffi::export]
pub fn sc_motion_animation_phase(animation: ScAnimation, t: f64) -> Option<f64> {
    phase_impl(&animation, t)
}

fn phase_impl(animation: &ScAnimation, t: f64) -> Option<f64> {
    if animation.duration <= 0.0 {
        return Some(0.0);
    }
    let elapsed = t - animation.delay;
    if elapsed < 0.0 {
        return match animation.fill_mode {
            ScFillMode::Backwards | ScFillMode::Both => Some(
                if matches!(
                    animation.direction,
                    ScDirection::Reverse | ScDirection::AlternateReverse
                ) {
                    1.0
                } else {
                    0.0
                },
            ),
            ScFillMode::None | ScFillMode::Forwards => None,
        };
    }
    let cycles = elapsed / animation.duration;
    let floored = cycles.floor();
    let cycle_index = floored as i64;
    let frac = cycles - floored;
    match animation.direction {
        ScDirection::Normal => Some(frac),
        ScDirection::Reverse => Some(1.0 - frac),
        ScDirection::Alternate => Some(if cycle_index % 2 == 0 {
            frac
        } else {
            1.0 - frac
        }),
        ScDirection::AlternateReverse => Some(if cycle_index % 2 == 0 {
            1.0 - frac
        } else {
            frac
        }),
    }
}

/// Evaluates the pose at virtual clock `t` using CSS per-property channel interpolation.
#[uniffi::export]
pub fn sc_motion_animation_pose(
    animation: ScAnimation,
    t: f64,
    base: ScMotionPose,
    base_fill: Option<ShNavRgba>,
    palette: Option<ScScenePalette>,
) -> ScMotionPose {
    let Some(p) = phase_impl(&animation, t) else {
        return base;
    };

    let transform = interpolate_channel(
        &animation.keyframes,
        animation.easing,
        p,
        base.transform(),
        |kf| kf.transform,
        sc_motion_transform_mix,
    );
    let opacity = interpolate_channel(
        &animation.keyframes,
        animation.easing,
        p,
        base.opacity,
        |kf| kf.opacity,
        |a, b, f| a + (b - a) * f,
    );
    let dash_offset = interpolate_channel(
        &animation.keyframes,
        animation.easing,
        p,
        base.dash_offset,
        |kf| kf.dash_offset,
        |a, b, f| a + (b - a) * f,
    );
    let blur = interpolate_channel(
        &animation.keyframes,
        animation.easing,
        p,
        base.blur,
        |kf| kf.blur,
        |a, b, f| a + (b - a) * f,
    );
    let fill_override = if let Some(pal) = palette {
        interpolate_channel(
            &animation.keyframes,
            animation.easing,
            p,
            base_fill,
            |kf| kf.fill.map(|tok| Some(pal.resolve(tok))),
            |a, b, f| match (a, b) {
                (Some(a), Some(b)) => Some(ShNavRgba {
                    red: a.red + (b.red - a.red) * f,
                    green: a.green + (b.green - a.green) * f,
                    blue: a.blue + (b.blue - a.blue) * f,
                    alpha: a.alpha + (b.alpha - a.alpha) * f,
                }),
                _ => {
                    if f < 0.5 {
                        a
                    } else {
                        b
                    }
                }
            },
        )
    } else {
        base_fill
    };

    ScMotionPose {
        tx: transform.tx,
        ty: transform.ty,
        rot: transform.rot,
        sx: transform.sx,
        sy: transform.sy,
        opacity,
        dash_offset,
        blur,
        fill_override,
    }
}

fn compile_channel_stops<Value: Copy>(
    keyframes: &[ScKeyframe],
    base: Value,
    extract: impl Fn(&ScKeyframe) -> Option<Value>,
) -> Vec<(f64, Value)> {
    let mut stops: Vec<(f64, Value)> = Vec::with_capacity(keyframes.len() + 2);
    for kf in keyframes {
        if let Some(v) = extract(kf) {
            if let Some(last) = stops.last_mut()
                && (last.0 - kf.offset).abs() < 1e-9
            {
                *last = (kf.offset, v);
            } else {
                if stops.is_empty() && kf.offset > 1e-9 {
                    stops.push((0.0, base));
                }
                stops.push((kf.offset, v));
            }
        }
    }
    if stops.is_empty() {
        return stops;
    }
    if stops[stops.len() - 1].0 < 1.0 - 1e-9 {
        stops.push((1.0, base));
    }
    stops
}

fn eval_compiled_stops<Value: Copy>(
    stops: &[(f64, Value)],
    easing: ScEasing,
    p: f64,
    base: Value,
    mix: impl Fn(Value, Value, f64) -> Value,
) -> Value {
    if stops.is_empty() {
        return base;
    }
    if p <= stops[0].0 {
        return stops[0].1;
    }
    let last = stops.len() - 1;
    if p >= stops[last].0 {
        return stops[last].1;
    }
    for i in 1..stops.len() {
        let a = stops[i - 1];
        let b = stops[i];
        if p <= b.0 || i == last {
            let span = b.0 - a.0;
            let raw = if span > 0.0 { (p - a.0) / span } else { 1.0 };
            let eased = sc_motion_easing_apply(easing, raw.clamp(0.0, 1.0));
            return mix(a.1, b.1, eased);
        }
    }
    base
}

fn interpolate_channel<Value: Copy>(
    keyframes: &[ScKeyframe],
    easing: ScEasing,
    p: f64,
    base: Value,
    extract: impl Fn(&ScKeyframe) -> Option<Value>,
    mix: impl Fn(Value, Value, f64) -> Value,
) -> Value {
    let stops = compile_channel_stops(keyframes, base, extract);
    eval_compiled_stops(&stops, easing, p, base, mix)
}

/// Input specification for one animated node in a compiled scene motion plan.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ScSceneAnimSlot {
    pub animation: ScAnimation,
    pub base: ScMotionPose,
    pub base_fill_token: Option<ScColorToken>,
}

struct CompiledAnimSlot {
    duration: f64,
    delay: f64,
    easing: ScEasing,
    direction: ScDirection,
    fill_mode: ScFillMode,
    base: ScMotionPose,
    base_fill_token: Option<ScColorToken>,
    transform_stops: Vec<(f64, ScTransform)>,
    opacity_stops: Vec<(f64, f64)>,
    dash_offset_stops: Vec<(f64, f64)>,
    blur_stops: Vec<(f64, f64)>,
    fill_stops: Vec<(f64, Option<ScColorToken>)>,
}

impl CompiledAnimSlot {
    fn new(slot: ScSceneAnimSlot) -> Self {
        let kf = &slot.animation.keyframes;
        let transform_stops = compile_channel_stops(kf, slot.base.transform(), |k| k.transform);
        let opacity_stops = compile_channel_stops(kf, slot.base.opacity, |k| k.opacity);
        let dash_offset_stops = compile_channel_stops(kf, slot.base.dash_offset, |k| k.dash_offset);
        let blur_stops = compile_channel_stops(kf, slot.base.blur, |k| k.blur);
        let fill_stops = compile_channel_stops(kf, slot.base_fill_token, |k| k.fill.map(Some));
        Self {
            duration: slot.animation.duration,
            delay: slot.animation.delay,
            easing: slot.animation.easing,
            direction: slot.animation.direction,
            fill_mode: slot.animation.fill_mode,
            base: slot.base,
            base_fill_token: slot.base_fill_token,
            transform_stops,
            opacity_stops,
            dash_offset_stops,
            blur_stops,
            fill_stops,
        }
    }

    fn phase(&self, t: f64) -> Option<f64> {
        if self.duration <= 0.0 {
            return None;
        }
        let elapsed = t - self.delay;
        if elapsed < 0.0 {
            return match self.fill_mode {
                ScFillMode::Backwards | ScFillMode::Both => Some(match self.direction {
                    ScDirection::Reverse | ScDirection::AlternateReverse => 1.0,
                    ScDirection::Normal | ScDirection::Alternate => 0.0,
                }),
                ScFillMode::None | ScFillMode::Forwards => None,
            };
        }
        let raw_iter = elapsed / self.duration;
        let iter_index = raw_iter.floor() as i64;
        let frac = raw_iter - (iter_index as f64);
        Some(match self.direction {
            ScDirection::Normal => frac,
            ScDirection::Reverse => 1.0 - frac,
            ScDirection::Alternate => {
                if iter_index % 2 == 0 {
                    frac
                } else {
                    1.0 - frac
                }
            }
            ScDirection::AlternateReverse => {
                if iter_index % 2 == 0 {
                    1.0 - frac
                } else {
                    frac
                }
            }
        })
    }

    fn evaluate(&self, t: f64, palette: &ScScenePalette) -> ScMotionPose {
        let Some(p) = self.phase(t) else {
            return self.base;
        };
        let transform = eval_compiled_stops(
            &self.transform_stops,
            self.easing,
            p,
            self.base.transform(),
            sc_motion_transform_mix,
        );
        let opacity = eval_compiled_stops(
            &self.opacity_stops,
            self.easing,
            p,
            self.base.opacity,
            |a, b, f| a + (b - a) * f,
        );
        let dash_offset = eval_compiled_stops(
            &self.dash_offset_stops,
            self.easing,
            p,
            self.base.dash_offset,
            |a, b, f| a + (b - a) * f,
        );
        let blur = eval_compiled_stops(
            &self.blur_stops,
            self.easing,
            p,
            self.base.blur,
            |a, b, f| a + (b - a) * f,
        );
        let fill_override = if self.fill_stops.is_empty() {
            self.base_fill_token.map(|tok| palette.resolve(tok))
        } else {
            eval_compiled_fill_stops(&self.fill_stops, self.easing, p, palette)
        };
        ScMotionPose {
            tx: transform.tx,
            ty: transform.ty,
            rot: transform.rot,
            sx: transform.sx,
            sy: transform.sy,
            opacity,
            dash_offset,
            blur,
            fill_override,
        }
    }
}

fn eval_compiled_fill_stops(
    stops: &[(f64, Option<ScColorToken>)],
    easing: ScEasing,
    p: f64,
    palette: &ScScenePalette,
) -> Option<ShNavRgba> {
    if stops.is_empty() {
        return None;
    }
    if p <= stops[0].0 {
        return stops[0].1.map(|tok| palette.resolve(tok));
    }
    let last = stops.len() - 1;
    if p >= stops[last].0 {
        return stops[last].1.map(|tok| palette.resolve(tok));
    }
    for i in 1..stops.len() {
        let a = stops[i - 1];
        let b = stops[i];
        if p <= b.0 || i == last {
            let span = b.0 - a.0;
            let raw = if span > 0.0 { (p - a.0) / span } else { 1.0 };
            let f = sc_motion_easing_apply(easing, raw.clamp(0.0, 1.0));
            let ca = a.1.map(|tok| palette.resolve(tok));
            let cb = b.1.map(|tok| palette.resolve(tok));
            return match (ca, cb) {
                (Some(a), Some(b)) => Some(ShNavRgba {
                    red: a.red + (b.red - a.red) * f,
                    green: a.green + (b.green - a.green) * f,
                    blue: a.blue + (b.blue - a.blue) * f,
                    alpha: a.alpha + (b.alpha - a.alpha) * f,
                }),
                _ => {
                    if f < 0.5 {
                        ca
                    } else {
                        cb
                    }
                }
            };
        }
    }
    stops[last].1.map(|tok| palette.resolve(tok))
}

/// Pre-compiled evaluator for all animated nodes in an `ActivitySceneDefinition`.
/// Built once per scene kind and called once per display-link frame across FFI.
#[derive(uniffi::Object)]
pub struct ScSceneMotionEvaluator {
    slots: Vec<CompiledAnimSlot>,
}

#[uniffi::export]
impl ScSceneMotionEvaluator {
    #[uniffi::constructor]
    pub fn new(slots: Vec<ScSceneAnimSlot>) -> Arc<Self> {
        Arc::new(Self {
            slots: slots.into_iter().map(CompiledAnimSlot::new).collect(),
        })
    }

    pub fn evaluate_frame(&self, t: f64, palette: ScScenePalette) -> Vec<ScMotionPose> {
        self.slots
            .iter()
            .map(|slot| slot.evaluate(t, &palette))
            .collect()
    }
}

/// Combined result of advancing `ScTransitionerState` and reading all frame blend parameters
/// in a single FFI round-trip.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ScTransitionerFrame {
    pub state: ScTransitionerState,
    pub current_opacity: f64,
    pub current_scale: f64,
    pub previous_opacity: f64,
    pub previous_scale: f64,
}

/// Advances the transitioner to `now` and returns the updated state together with all four
/// crossfade blend values in one FFI call.
#[uniffi::export]
pub fn sc_transitioner_advance_frame(state: ScTransitionerState, now: f64) -> ScTransitionerFrame {
    let next = sc_transitioner_advance(state, now);
    let current_opacity = transitioner_current_opacity_ref(&next, now);
    let current_scale = transitioner_current_scale_ref(&next, now);
    let previous_opacity = transitioner_previous_opacity_ref(&next, now);
    let previous_scale = transitioner_previous_scale_ref(&next, now);
    ScTransitionerFrame {
        state: next,
        current_opacity,
        current_scale,
        previous_opacity,
        previous_scale,
    }
}

// MARK: - Activity Scene Transitioner Exports

#[uniffi::export]
pub fn sc_transitioner_init(initial: String, now: f64) -> ScTransitionerState {
    ScTransitionerState {
        current: initial,
        previous: None,
        pending: None,
        shown_at: now,
        fade_started_at: None,
        current_clock: 0.0,
        previous_clock: 0.0,
        is_stopping: false,
        wind_down_started_at: None,
        last_tick_at: now,
    }
}

#[uniffi::export]
pub fn sc_transitioner_request(
    state: ScTransitionerState,
    kind: String,
    now: f64,
) -> ScTransitionerState {
    let mut s = sc_transitioner_advance(state, now);
    if kind == s.current {
        s.pending = None;
        return s;
    }
    if now - s.shown_at >= HOLD_DURATION {
        commit_transition(&mut s, kind, now);
    } else {
        s.pending = Some(kind);
    }
    s
}

#[uniffi::export]
pub fn sc_transitioner_set_stopping(
    state: ScTransitionerState,
    stopping: bool,
    now: f64,
) -> ScTransitionerState {
    let mut s = sc_transitioner_advance(state, now);
    if stopping == s.is_stopping {
        return s;
    }
    s.is_stopping = stopping;
    s.wind_down_started_at = stopping.then_some(now);
    s
}

#[uniffi::export]
pub fn sc_transitioner_advance(mut state: ScTransitionerState, now: f64) -> ScTransitionerState {
    let clamped_now = state.last_tick_at.max(now);
    let virtual_delta = integrated_virtual_delta(&state, state.last_tick_at, clamped_now);
    state.current_clock += virtual_delta;
    if state.previous.is_some() {
        state.previous_clock += virtual_delta;
    }
    state.last_tick_at = clamped_now;

    if let Some(fade_start) = state.fade_started_at
        && clamped_now - fade_start >= FADE_DURATION
    {
        state.previous = None;
        state.fade_started_at = None;
    }

    if let Some(next_kind) = state.pending.clone()
        && clamped_now - state.shown_at >= HOLD_DURATION
    {
        let transition_at = state.shown_at + HOLD_DURATION;
        if next_kind == state.current {
            state.pending = None;
        } else {
            // Advance crossfade age accurately if `now` overshot the hold boundary.
            commit_transition(&mut state, next_kind, transition_at);
            if let Some(fade_start) = state.fade_started_at
                && clamped_now - fade_start >= FADE_DURATION
            {
                state.previous = None;
                state.fade_started_at = None;
            }
        }
    }

    state
}

/// Playback speed in `0...1` at wall time `now`.
#[uniffi::export]
pub fn sc_transitioner_playback_rate(state: ScTransitionerState, now: f64) -> f64 {
    if !state.is_stopping {
        return 1.0;
    }
    let Some(start) = state.wind_down_started_at else {
        return 1.0;
    };
    (1.0 - (now - start).max(0.0) / WIND_DOWN_DURATION).max(0.0)
}

fn transitioner_current_opacity_ref(state: &ScTransitionerState, now: f64) -> f64 {
    let Some(fade_start) = state.fade_started_at else {
        return 1.0;
    };
    let p = ((now - fade_start) / FADE_DURATION).clamp(0.0, 1.0);
    sc_motion_easing_apply(ScEasing::EaseOut, p)
}

fn transitioner_previous_opacity_ref(state: &ScTransitionerState, now: f64) -> f64 {
    if state.previous.is_none() {
        return 0.0;
    }
    let Some(fade_start) = state.fade_started_at else {
        return 0.0;
    };
    let p = ((now - fade_start) / FADE_DURATION).clamp(0.0, 1.0);
    1.0 - sc_motion_easing_apply(ScEasing::EaseOut, p)
}

fn transitioner_current_scale_ref(state: &ScTransitionerState, now: f64) -> f64 {
    let Some(fade_start) = state.fade_started_at else {
        return 1.0;
    };
    let p = ((now - fade_start) / FADE_DURATION).clamp(0.0, 1.0);
    0.95 + 0.05 * sc_motion_easing_apply(MOTION_EASE, p)
}

fn transitioner_previous_scale_ref(state: &ScTransitionerState, now: f64) -> f64 {
    if state.previous.is_none() {
        return 1.0;
    }
    let Some(fade_start) = state.fade_started_at else {
        return 1.0;
    };
    let p = ((now - fade_start) / FADE_DURATION).clamp(0.0, 1.0);
    1.0 - 0.02 * sc_motion_easing_apply(ScEasing::EaseOut, p)
}

/// Opacity `0...1` of the incoming `current` layer at wall time `now`.
#[uniffi::export]
pub fn sc_transitioner_current_opacity(state: ScTransitionerState, now: f64) -> f64 {
    transitioner_current_opacity_ref(&state, now)
}

/// Opacity `0...1` of the outgoing `previous` layer at wall time `now`.
#[uniffi::export]
pub fn sc_transitioner_previous_opacity(state: ScTransitionerState, now: f64) -> f64 {
    transitioner_previous_opacity_ref(&state, now)
}

/// Subtle scale settle (`0.95 -> 1.0`) for the incoming `current` layer during crossfade.
#[uniffi::export]
pub fn sc_transitioner_current_scale(state: ScTransitionerState, now: f64) -> f64 {
    transitioner_current_scale_ref(&state, now)
}

/// Subtle scale recede (`1.0 -> 0.98`) for the outgoing `previous` layer during crossfade.
#[uniffi::export]
pub fn sc_transitioner_previous_scale(state: ScTransitionerState, now: f64) -> f64 {
    transitioner_previous_scale_ref(&state, now)
}

fn commit_transition(state: &mut ScTransitionerState, next_kind: String, transition_at: f64) {
    state.previous = Some(std::mem::replace(&mut state.current, next_kind));
    state.previous_clock = state.current_clock;
    state.current_clock = (state.last_tick_at - transition_at).max(0.0);
    state.shown_at = transition_at;
    state.fade_started_at = Some(transition_at);
    state.pending = None;
}

/// Exact integral of `playback_rate(u)` over `[a, b]` so wind-down is frame-rate independent.
fn integrated_virtual_delta(state: &ScTransitionerState, a: f64, b: f64) -> f64 {
    if b <= a {
        return 0.0;
    }
    if !state.is_stopping {
        return b - a;
    }
    let Some(start) = state.wind_down_started_at else {
        return b - a;
    };
    let end = start + WIND_DOWN_DURATION;
    if b <= start {
        return b - a;
    }
    if a >= end {
        return 0.0;
    }
    let pre = (start - a).max(0.0);
    let u0 = a.max(start);
    let u1 = b.min(end);
    let r0 = (1.0 - (u0 - start) / WIND_DOWN_DURATION).max(0.0);
    let r1 = (1.0 - (u1 - start) / WIND_DOWN_DURATION).max(0.0);
    let decel = 0.5 * (r0 + r1) * (u1 - u0);
    pre + decel
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_pose() -> ScMotionPose {
        ScMotionPose {
            tx: 0.0,
            ty: 0.0,
            rot: 0.0,
            sx: 1.0,
            sy: 1.0,
            opacity: 1.0,
            dash_offset: 0.0,
            blur: 0.0,
            fill_override: None,
        }
    }

    fn kf(offset: f64, ty: Option<f64>, opacity: Option<f64>) -> ScKeyframe {
        ScKeyframe {
            offset,
            transform: ty.map(|ty| ScTransform {
                ty,
                ..ScTransform::IDENTITY
            }),
            opacity,
            dash_offset: None,
            blur: None,
            fill: None,
        }
    }

    #[test]
    fn transitioner_hold_rapid_skip_crossfade_and_wind_down() {
        let mut t = sc_transitioner_init("thinking".into(), 0.0);

        // Rapid transient kind inside 800ms hold gets skipped when superseded before hold expires.
        t = sc_transitioner_request(t, "reading-code".into(), 0.2);
        t = sc_transitioner_request(t, "writing-code".into(), 0.4);
        assert_eq!(t.current, "thinking");
        assert_eq!(t.previous, None);

        t = sc_transitioner_advance(t, 0.79);
        assert_eq!(t.current, "thinking");

        // Hold expires at 0.8s -> switches directly to writing-code, skips reading-code, starts 240ms crossfade + scale settle.
        t = sc_transitioner_advance(t, 0.92);
        assert_eq!(t.current, "writing-code");
        assert_eq!(t.previous.as_deref(), Some("thinking"));
        let cur_op = sc_transitioner_current_opacity(t.clone(), 0.92);
        let prev_op = sc_transitioner_previous_opacity(t.clone(), 0.92);
        let cur_sc = sc_transitioner_current_scale(t.clone(), 0.92);
        let prev_sc = sc_transitioner_previous_scale(t.clone(), 0.92);
        assert!(cur_op > 0.1 && cur_op < 1.0);
        assert!(prev_op > 0.0 && prev_op < 0.9);
        assert!(cur_sc > 0.95 && cur_sc < 1.0);
        assert!(prev_sc > 0.98 && prev_sc < 1.0);

        // Crossfade finishes at 0.8 + 0.24 = 1.04s.
        t = sc_transitioner_advance(t, 1.05);
        assert_eq!(t.previous, None);
        assert!((sc_transitioner_current_opacity(t.clone(), 1.05) - 1.0).abs() < 1e-6);
        assert!((sc_transitioner_current_scale(t.clone(), 1.05) - 1.0).abs() < 1e-6);
        assert!((sc_transitioner_previous_scale(t.clone(), 1.05) - 1.0).abs() < 1e-6);

        // Returning to current kind inside hold cancels pending transition.
        t = sc_transitioner_request(t, "tests".into(), 1.1);
        t = sc_transitioner_request(t, "writing-code".into(), 1.2);
        t = sc_transitioner_advance(t, 2.0);
        assert_eq!(t.current, "writing-code");
        assert_eq!(t.previous, None);

        // Wind-down coasts linearly to 0 over 600ms (exact integral = 0.3s virtual clock advance).
        t = sc_transitioner_set_stopping(t, true, 2.0);
        assert!((sc_transitioner_playback_rate(t.clone(), 2.0) - 1.0).abs() < 1e-6);
        assert!((sc_transitioner_playback_rate(t.clone(), 2.3) - 0.5).abs() < 1e-6);
        assert!((sc_transitioner_playback_rate(t.clone(), 2.6) - 0.0).abs() < 1e-6);

        let clock_before_stop = t.current_clock;
        t = sc_transitioner_advance(t, 2.6);
        assert!((t.current_clock - clock_before_stop - 0.3).abs() < 1e-6);

        // Virtual clock remains frozen once wound down.
        t = sc_transitioner_advance(t, 4.0);
        assert!((t.current_clock - clock_before_stop - 0.3).abs() < 1e-6);

        // Canceling stop resumes normal playback speed.
        t = sc_transitioner_set_stopping(t, false, 4.0);
        assert!((sc_transitioner_playback_rate(t.clone(), 4.0) - 1.0).abs() < 1e-6);
        t = sc_transitioner_advance(t, 4.5);
        assert!((t.current_clock - clock_before_stop - 0.8).abs() < 1e-6);
    }

    #[test]
    fn per_channel_interpolation_steps_and_easings() {
        let scan = ScAnimation {
            name: "scene-scan".into(),
            duration: 2.2,
            delay: 0.0,
            easing: ScEasing::Linear,
            direction: ScDirection::Normal,
            fill_mode: ScFillMode::None,
            keyframes: vec![
                kf(0.0, Some(-13.0), Some(0.0)),
                kf(0.12, None, Some(0.25)),
                kf(0.88, None, Some(0.25)),
                kf(1.0, Some(17.0), Some(0.0)),
            ],
        };
        let mut base = default_pose();
        base.opacity = 0.25;
        let mid = sc_motion_animation_pose(scan, 1.1, base, None, None);
        assert!((mid.ty - 2.0).abs() < 1e-6);
        assert!((mid.opacity - 0.25).abs() < 1e-6);

        // Stepped easing.
        let steps3 = ScAnimation {
            name: "scene-scroll-3".into(),
            duration: 3.0,
            delay: 0.0,
            easing: ScEasing::Steps { count: 3 },
            direction: ScDirection::Normal,
            fill_mode: ScFillMode::None,
            keyframes: vec![kf(1.0, Some(-30.0), None)],
        };
        assert!(
            (sc_motion_animation_pose(steps3.clone(), 0.5, default_pose(), None, None).ty - 0.0)
                .abs()
                < 1e-6
        );
        assert!(
            (sc_motion_animation_pose(steps3.clone(), 1.01, default_pose(), None, None).ty
                - (-10.0))
                .abs()
                < 1e-6
        );
        assert!(
            (sc_motion_animation_pose(steps3, 2.01, default_pose(), None, None).ty - (-20.0)).abs()
                < 1e-6
        );

        // Positive delay + fillMode: .none vs .both.
        let anim_none = ScAnimation {
            name: "n".into(),
            duration: 2.0,
            delay: 0.5,
            easing: ScEasing::Ease,
            direction: ScDirection::Normal,
            fill_mode: ScFillMode::None,
            keyframes: vec![kf(0.0, None, Some(0.0)), kf(1.0, None, Some(1.0))],
        };
        let mut anim_both = anim_none.clone();
        anim_both.name = "b".into();
        anim_both.fill_mode = ScFillMode::Both;
        let mut base07 = default_pose();
        base07.opacity = 0.7;
        assert!(
            (sc_motion_animation_pose(anim_none, 0.2, base07, None, None).opacity - 0.7).abs()
                < 1e-6
        );
        assert!(
            (sc_motion_animation_pose(anim_both, 0.2, base07, None, None).opacity - 0.0).abs()
                < 1e-6
        );

        // `--motion-ease` endpoints & monotonicity.
        assert!((sc_motion_easing_apply(MOTION_EASE, 0.0) - 0.0).abs() < 1e-6);
        assert!((sc_motion_easing_apply(MOTION_EASE, 1.0) - 1.0).abs() < 1e-6);
        assert!(sc_motion_easing_apply(MOTION_EASE, 0.25) > 0.5);
        assert_eq!(
            sc_motion_easing_css_name(MOTION_EASE),
            "cubic-bezier(0.16, 1, 0.3, 1)"
        );
        assert_eq!(
            sc_motion_easing_css_name(ScEasing::Steps { count: 3 }),
            "steps(3)"
        );
    }

    #[test]
    fn keyframe_stops_and_fill_interpolation() {
        let stops = sc_motion_keyframe_stops_percent(vec![
            kf(0.5, None, None),
            kf(0.0, None, None),
            kf(0.5, None, None),
            kf(1.0, None, None),
        ]);
        assert_eq!(stops, vec![0.0, 50.0, 100.0]);

        let black = ShNavRgba {
            red: 0.0,
            green: 0.0,
            blue: 0.0,
            alpha: 1.0,
        };
        let white = ShNavRgba {
            red: 1.0,
            green: 1.0,
            blue: 1.0,
            alpha: 1.0,
        };
        let palette = ScScenePalette {
            accent: white,
            state_done: black,
            state_progress: black,
            text: black,
            text_tertiary: black,
            surface: black,
            surface_raised: black,
            surface_sunken: black,
            border_subtle: black,
            border_strong: black,
        };
        let anim = ScAnimation {
            name: "fill".into(),
            duration: 2.0,
            delay: 0.0,
            easing: ScEasing::Linear,
            direction: ScDirection::Normal,
            fill_mode: ScFillMode::None,
            keyframes: vec![ScKeyframe {
                offset: 1.0,
                transform: None,
                opacity: None,
                dash_offset: None,
                blur: None,
                fill: Some(ScColorToken::Accent),
            }],
        };
        let pose = sc_motion_animation_pose(anim, 1.0, default_pose(), Some(black), Some(palette));
        let fill = pose.fill_override.unwrap();
        assert!((fill.red - 0.5).abs() < 1e-6);
        assert!((fill.green - 0.5).abs() < 1e-6);
        assert!((fill.blue - 0.5).abs() < 1e-6);
    }

    #[test]
    fn compiled_evaluator_and_advance_frame_match_individual_calls() {
        let black = ShNavRgba {
            red: 0.0,
            green: 0.0,
            blue: 0.0,
            alpha: 1.0,
        };
        let accent = ShNavRgba {
            red: 1.0,
            green: 0.4,
            blue: 0.2,
            alpha: 1.0,
        };
        let palette = ScScenePalette {
            accent,
            state_done: black,
            state_progress: black,
            text: black,
            text_tertiary: black,
            surface: black,
            surface_raised: black,
            surface_sunken: black,
            border_subtle: black,
            border_strong: black,
        };
        let anim1 = ScAnimation {
            name: "float".into(),
            duration: 2.0,
            delay: 0.25,
            easing: ScEasing::EaseInOut,
            direction: ScDirection::Alternate,
            fill_mode: ScFillMode::Backwards,
            keyframes: vec![kf(0.5, Some(-4.0), Some(0.5))],
        };
        let anim2 = ScAnimation {
            name: "fill".into(),
            duration: 1.5,
            delay: 0.0,
            easing: ScEasing::Linear,
            direction: ScDirection::Normal,
            fill_mode: ScFillMode::None,
            keyframes: vec![ScKeyframe {
                offset: 1.0,
                transform: None,
                opacity: None,
                dash_offset: None,
                blur: None,
                fill: Some(ScColorToken::Accent),
            }],
        };
        let evaluator = ScSceneMotionEvaluator::new(vec![
            ScSceneAnimSlot {
                animation: anim1.clone(),
                base: default_pose(),
                base_fill_token: None,
            },
            ScSceneAnimSlot {
                animation: anim2.clone(),
                base: default_pose(),
                base_fill_token: Some(ScColorToken::Surface),
            },
        ]);
        for t in [0.0, 0.1, 0.75, 1.5, 3.25] {
            let batched = evaluator.evaluate_frame(t, palette);
            let p1 =
                sc_motion_animation_pose(anim1.clone(), t, default_pose(), None, Some(palette));
            let p2 = sc_motion_animation_pose(
                anim2.clone(),
                t,
                default_pose(),
                Some(palette.resolve(ScColorToken::Surface)),
                Some(palette),
            );
            assert_eq!(batched, vec![p1, p2], "mismatch at t={t}");
        }

        let mut s = sc_transitioner_init("thinking".into(), 0.0);
        s = sc_transitioner_request(s, "writing-code".into(), 0.2);
        let frame = sc_transitioner_advance_frame(s.clone(), 0.92);
        let expected_state = sc_transitioner_advance(s, 0.92);
        assert_eq!(frame.state, expected_state);
        assert_eq!(
            frame.current_opacity,
            sc_transitioner_current_opacity(expected_state.clone(), 0.92)
        );
        assert_eq!(
            frame.current_scale,
            sc_transitioner_current_scale(expected_state.clone(), 0.92)
        );
        assert_eq!(
            frame.previous_opacity,
            sc_transitioner_previous_opacity(expected_state.clone(), 0.92)
        );
        assert_eq!(
            frame.previous_scale,
            sc_transitioner_previous_scale(expected_state, 0.92)
        );
    }
}
