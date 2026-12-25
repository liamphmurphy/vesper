//! Paint the shared activity artwork (`vesper_client_scenes::artwork`) on the 144x72 stage.
//! The catalog, its tracks and the crossfade clock live in the shared crate; this file only
//! resolves inks to the window palette and hands the SVG to the frame rasterizer.
use super::character::frame;
use crate::shell::style as hig;
use crate::shell::{BG, BORDER, MUTED, TEXT, palette};
use gpui::{Animation, AnimationExt, Div, div, prelude::*, px};
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};
use vesper_client_scenes::artwork::{ScArtInk, ScArtLayer, artwork_svg, sc_artwork_has_scene};
use vesper_client_scenes::motion::*;

pub(in crate::shell) fn illustration(kind: &'static str) -> Div {
    div()
        .w(px(76.))
        .h(px(42.))
        .flex_none()
        .child(frame(move |_| svg(&[still(kind)])))
}
#[derive(Default)]
pub(super) struct Stage(RefCell<Option<(Instant, ScTransitionerState)>>);
impl Stage {
    pub(super) fn view(&self, i: usize, kind: &str, reduce: bool) -> Option<gpui::AnyElement> {
        // Generic work and unrecognized tools have a text status but no illustration.
        if !sc_artwork_has_scene(kind.into()) {
            return None;
        }
        let stage = div()
            .debug_selector(|| "activity-scene".into())
            .w(px(116.))
            .max_w_full()
            .h(px(58.))
            .flex_shrink_0()
            .overflow_hidden();
        if reduce {
            let kind = kind.to_owned();
            let still = stage.child(frame(move |_| svg(&[still(&kind)])));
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
                        if paused {
                            return svg(&[still(&kind)]);
                        }
                        let f = sc_transitioner_advance_frame(state, start.elapsed().as_secs_f64());
                        let mut layers = Vec::with_capacity(2);
                        if let Some(old) = &f.state.previous {
                            layers.push(ScArtLayer {
                                kind: old.clone(),
                                clock: Some(f.state.previous_clock),
                                opacity: f.previous_opacity,
                                scale: f.previous_scale,
                            });
                        }
                        layers.push(ScArtLayer {
                            kind: f.state.current.clone(),
                            clock: Some(f.state.current_clock),
                            opacity: f.current_opacity,
                            scale: f.current_scale,
                        });
                        svg(&layers)
                    }))
                },
            )
            .into_any_element();
        Some(animated)
    }
}

fn still(kind: &str) -> ScArtLayer {
    ScArtLayer {
        kind: kind.into(),
        clock: None,
        opacity: 1.,
        scale: 1.,
    }
}

fn svg(layers: &[ScArtLayer]) -> String {
    artwork_svg(layers, |ink| palette::raw(role(ink)))
}

/// The window palette role for each shared ink; `ink_roles_are_the_shared_tokens` keeps the
/// pairs in step with `sc_artwork_ink_token`.
fn role(ink: ScArtInk) -> u32 {
    match ink {
        ScArtInk::Accent => hig::BLUE,
        ScArtInk::Selected => hig::SELECTED,
        ScArtInk::Mint => hig::GREEN,
        ScArtInk::Rose => hig::PINK,
        ScArtInk::Gold => hig::ORANGE,
        ScArtInk::Sky => hig::VIOLET,
        ScArtInk::Line => MUTED,
        ScArtInk::Well => BG,
        ScArtInk::Ink => TEXT,
        ScArtInk::Face => hig::RAISED,
        ScArtInk::Faint => BORDER,
    }
}

#[cfg(test)]
mod tests {
    use super::{role, still, svg};
    use vesper_client_scenes::artwork::{
        ScArtInk, ScArtLayer, artwork_kinds, sc_artwork_ink_token,
    };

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
    fn every_catalog_frame_rasterizes() {
        let renderer = gpui::SvgRenderer::new(std::sync::Arc::new(()));
        for kind in artwork_kinds() {
            for layer in [
                still(kind),
                ScArtLayer {
                    clock: Some(1.55),
                    opacity: 0.6,
                    scale: 0.9,
                    ..still(kind)
                },
            ] {
                renderer
                    .parse_svg(svg(&[layer]).as_bytes())
                    .unwrap_or_else(|e| panic!("{kind} {e:?}"));
            }
        }
    }

    #[test]
    fn ink_roles_are_the_shared_tokens() {
        for ink in ScArtInk::ALL {
            assert_eq!(
                crate::shell::palette::role_token(role(ink)),
                Some(sc_artwork_ink_token(ink).as_str()),
                "{ink:?}"
            );
        }
    }
}
