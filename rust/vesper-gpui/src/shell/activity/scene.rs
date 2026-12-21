//! Compile the shared catalog once. Only animated SVG attributes change between frames.
use super::character::frame;
use crate::shell::style as hig;
use crate::shell::{BG, BORDER, MUTED, TEXT, palette};
use gpui::{Animation, AnimationExt, Div, div, prelude::*, px};
use serde::Deserialize;
use std::{
    cell::RefCell,
    fmt::Write as _,
    time::{Duration, Instant},
};
use std::{collections::HashMap, sync::LazyLock};
use vesper_client_scenes::motion::*;

pub(in crate::shell) fn illustration(kind: &'static str) -> Div {
    div()
        .w(px(76.))
        .h(px(42.))
        .flex_none()
        .child(frame(move |_| {
            let mut out = String::from(STAGE);
            paint(&mut out, kind, None, 1., 1.);
            out.push_str("</svg>");
            out
        }))
}
#[derive(Default)]
pub(super) struct Stage(RefCell<Option<(Instant, ScTransitionerState)>>);
impl Stage {
    pub(super) fn view(&self, i: usize, kind: &str, reduce: bool) -> Option<gpui::AnyElement> {
        // Generic work and unrecognized tools have a text status but no illustration.
        SCENES.get(kind)?;
        let stage = div()
            .debug_selector(|| "activity-scene".into())
            .w(px(116.))
            .max_w_full()
            .h(px(58.))
            .flex_shrink_0()
            .overflow_hidden();
        if reduce {
            let kind = kind.to_owned();
            let still = stage.child(frame(move |_| {
                let mut out = String::from(STAGE);
                paint(&mut out, &kind, None, 1., 1.);
                out.push_str("</svg>");
                out
            }));
            return Some(still.into_any_element());
        }
        let mut clock = self.0.borrow_mut();
        let (start, state) =
            clock.get_or_insert_with(|| (Instant::now(), sc_transitioner_init(kind.into(), 0.)));
        *state = sc_transitioner_request(state.clone(), kind.into(), start.elapsed().as_secs_f64());
        let start = *start;
        let state = state.clone();
        let kind = kind.to_owned();
        let animated = stage
            .with_animation(
                ("tool-scene", i),
                Animation::new(Duration::from_secs(60))
                    .repeat()
                    .with_max_fps(30.),
                move |v, _| {
                    let state = state.clone();
                    let kind = kind.clone();
                    v.child(frame(move |paused| {
                        let mut out = String::from(STAGE);
                        if paused {
                            paint(&mut out, &kind, None, 1., 1.);
                        } else {
                            let f =
                                sc_transitioner_advance_frame(state, start.elapsed().as_secs_f64());
                            if let Some(old) = &f.state.previous {
                                paint(
                                    &mut out,
                                    old,
                                    Some(f.state.previous_clock),
                                    f.previous_opacity,
                                    f.previous_scale,
                                );
                            }
                            paint(
                                &mut out,
                                &f.state.current,
                                Some(f.state.current_clock),
                                f.current_opacity,
                                f.current_scale,
                            );
                        }
                        out.push_str("</svg>");
                        out
                    }))
                },
            )
            .into_any_element();
        Some(animated)
    }
}

const STAGE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="144" height="72" viewBox="0 0 144 72" stroke-linecap="round" stroke-linejoin="round">"#;

// Each @ is an attribute slot on a group, in document order. Pivots are
// local to that group, so the underlying drawing stays intact when still.
#[derive(Deserialize)]
struct Scene {
    art: String,
    tracks: Vec<Track>,
}
#[derive(Deserialize)]
struct Track {
    kind: String,
    center: [f64; 2],
    #[serde(default)]
    delay: f64,
    #[serde(default)]
    dx: f64,
}

static SCENES: LazyLock<HashMap<String, Scene>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("artwork.json")).expect("bundled activity artwork")
});

fn paint(out: &mut String, kind: &str, time: Option<f64>, alpha: f64, scale: f64) {
    let Some(scene) = SCENES.get(kind) else {
        return;
    };
    let _ = write!(
        out,
        "<g opacity='{alpha:.3}' transform='translate(72 36) scale({scale:.4}) translate(-72 -36)'>"
    );
    let mut tracks = scene.tracks.iter();
    for (i, fragment) in scene.art.split('@').enumerate() {
        if i > 0
            && let Some(track) = tracks.next()
            && let Some(t) = time
        {
            track.write(out, t)
        }
        let mut pieces = fragment.split("var(--");
        out.push_str(pieces.next().unwrap());
        for piece in pieces {
            let (name, rest) = piece.split_once(')').unwrap();
            let color = match name {
                "a" => hig::BLUE,
                "b" => hig::SELECTED,
                "mint" => hig::GREEN,
                "rose" => hig::PINK,
                "gold" => hig::ORANGE,
                "sky" => hig::VIOLET,
                "line" => MUTED,
                "well" => BG,
                "ink" => TEXT,
                "face" => hig::RAISED,
                "faint" => BORDER,
                _ => unreachable!(),
            };
            let _ = write!(out, "#{:06x}{rest}", palette::raw(color));
        }
    }
    out.push_str("</g>");
}

// Interpolate only the properties keyed by the artist. Consecutive equal
// values hold the pose without tying animation speed to the display rate.
fn sample(phase: f64, keys: &[(f64, f64)]) -> f64 {
    for pair in keys.windows(2) {
        let [(t0, v0), (t1, v1)] = [pair[0], pair[1]];
        if phase <= t1 {
            let x = ((phase - t0) / (t1 - t0)).clamp(0., 1.);
            return v0 + (v1 - v0) * x * x * (3. - 2. * x);
        }
    }
    keys.last().unwrap().1
}

impl Track {
    fn write(&self, out: &mut String, seconds: f64) {
        let kind = self.kind.as_str();
        let duration = match kind {
            "orbit" => 9.,
            "slide" => 3.,
            "select" => 4.5,
            "search" | "float" => 4.,
            "level" => 2.1,
            "drop" => 3.1,
            "glow" => 2.6,
            _ => 3.5,
        };
        let t = ((seconds - self.delay) / duration).rem_euclid(1.) * 100.;
        let key = |keys: &[(f64, f64)]| sample(t, keys);
        let pulse = |start, end| key(&[(0., 0.), (start, 1.), (end, 1.), (100., 0.)]);
        let (mut x, mut y, mut angle, mut sx, mut sy, mut opacity) = (0., 0., 0., 1., 1., 1.);
        match kind {
            "orbit" => angle = t * 3.6,
            "slide" => {
                x = self.dx * key(&[(13., 0.), (83., 1.)]);
                opacity = key(&[(13., 0.), (23., 1.), (69., 1.), (83., 0.)]);
            }
            "up" => y = key(&[(0., 0.), (42., -7.), (55., -7.), (78., 0.)]),
            "select" => {
                y = key(&[
                    (20., 0.),
                    (33., 16.),
                    (46., 16.),
                    (60., 32.),
                    (70., 32.),
                    (82., 16.),
                    (100., 0.),
                ])
            }
            "read" => {
                y = key(&[
                    (22., 0.),
                    (42., 6.),
                    (58., 6.),
                    (69., 12.),
                    (80., 12.),
                    (100., 0.),
                ])
            }
            "search" => {
                x = key(&[(12., -5.), (40., 5.), (70., 1.), (100., -5.)]);
                y = key(&[(12., -2.), (40., 0.), (70., 4.), (100., -2.)])
            }
            "float" => y = -3. * pulse(50., 50.),
            "drift" => {
                x = -7. * pulse(45., 68.);
                y = key(&[(0., 0.), (45., -4.), (68., -3.), (100., 0.)]);
                sx = key(&[(45., 1.), (68., 0.94), (100., 1.)]);
                sy = sx
            }
            "write" => {
                x = key(&[
                    (0., -4.),
                    (20., 0.),
                    (34., 2.),
                    (49., 5.),
                    (61., 9.),
                    (80., 2.),
                    (100., -4.),
                ]);
                y = key(&[
                    (0., 1.),
                    (20., -3.),
                    (34., 0.),
                    (49., -2.),
                    (61., 0.),
                    (80., -4.),
                    (100., 1.),
                ])
            }
            "level" => sy = key(&[(0., 0.5), (45., 1.), (90., 0.5)]),
            "drop" => y = -5. + 6. * pulse(45., 70.),
            "tilt" => angle = 9. * pulse(45., 60.),
            "bar" => sy = 1. - 0.35 * pulse(50., 50.),
            "nudge" => x = 4. * pulse(40., 62.),
            "glow" => opacity = 0.5 + 0.5 * pulse(42., 68.),
            "wide" => x = 42. * pulse(50., 65.),
            "cell" => {
                x = 18. * pulse(40., 65.);
                y = key(&[(40., 0.), (65., 11.), (100., 0.)])
            }
            "twinkle" => {
                let a = pulse(48., 48.);
                sx = 0.68 + 0.44 * a;
                sy = sx;
                angle = 15. * a;
                opacity = 0.58 + 0.42 * a;
            }
            "ink" => sx = 1. - 0.4 * pulse(50., 50.),
            _ => unreachable!(),
        }
        let [cx, cy] = self.center;
        let _ = write!(
            out,
            "opacity='{opacity:.3}' transform='translate({:.2} {:.2}) rotate({angle:.2}) scale({sx:.3} {sy:.3}) translate({} {})'",
            cx + x,
            cy + y,
            -cx,
            -cy
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{SCENES, STAGE, paint};

    #[test]
    fn generic_work_never_takes_the_portrait_slot() {
        let stage = super::Stage::default();
        for still in [false, true] {
            assert!(stage.view(0, "thinking", still).is_none());
            assert!(stage.view(0, "unknown-tool", still).is_none());
            assert!(stage.view(0, "writing-reply", still).is_some());
        }
    }

    #[test]
    fn catalog_frames_parse_and_motion_changes_the_drawing() {
        let renderer = gpui::SvgRenderer::new(std::sync::Arc::new(()));
        let draw = |kind: &str, time: Option<f64>| {
            let mut out = String::from(STAGE);
            paint(&mut out, kind, time, 1., 1.);
            out.push_str("</svg>");
            renderer
                .parse_svg(out.as_bytes())
                .unwrap_or_else(|e| panic!("{kind} {e:?}"));
            out
        };
        let catalog: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../protocol/activity-scenes/fixtures.json"
        ))
        .unwrap();
        let mut seen = std::collections::HashSet::new();
        let kinds = catalog["kinds"].as_array().unwrap();
        assert_eq!(kinds.len(), 71);
        for kind in kinds {
            let kind = kind.as_str().unwrap();
            if kind == "thinking" {
                assert!(!SCENES.contains_key(kind));
                continue;
            }
            let scene = &SCENES[kind];
            assert_eq!(scene.art.matches('@').count(), scene.tracks.len());
            assert!(seen.insert(draw(kind, None)), "duplicate drawing {kind}");
            assert_ne!(draw(kind, Some(0.)), draw(kind, Some(1.55)), "{kind}");
        }
        assert_eq!(seen.len(), SCENES.len());
    }
}
