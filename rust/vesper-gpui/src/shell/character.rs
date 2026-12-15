//! A small native pose renderer for Nova and the propose_persona card.
use gpui::{prelude::*, *};
use std::{
    sync::{Arc, LazyLock},
    time::Duration,
};
use vesper_client_scenes::{
    character::ScCharacterState as State,
    character_animator::{ScCharPartSpec, ScCharRigEvaluator, sc_char_motion_spec},
};

static RIG: LazyLock<Arc<ScCharRigEvaluator>> = LazyLock::new(|| {
    let mut parts = Vec::new();
    for (state, motion) in [
        (State::Idle, "float"),
        (State::Creating, "bounce"),
        (State::NeedsYou, "pulse"),
    ] {
        for (path, animation) in [("body", motion), ("eyes", "blink")] {
            let spec = sc_char_motion_spec(animation.into()).unwrap();
            parts.push(ScCharPartSpec {
                state,
                path: path.into(),
                duration: spec.duration,
                spec,
                origin_x: 32.,
                origin_y: 32.,
                delay: 0.,
                underlying_opacity: 1.,
            });
        }
    }
    ScCharRigEvaluator::new(parts)
});

pub fn nova(id: usize, working: bool, proposal: bool) -> impl IntoElement {
    let state = if proposal {
        State::NeedsYou
    } else if working {
        State::Creating
    } else {
        State::Idle
    };
    div().size(px(36.)).flex_shrink_0().with_animation(
        ("nova", id),
        Animation::new(Duration::from_secs(11))
            .repeat_synced()
            .with_max_fps(20.),
        move |v, phase| {
            v.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let pose = RIG.evaluate_frame(state, f64::from(phase) * 11.);
                        let body = pose[0].affine;
                        let eyes = pose[1].affine.d as f32;
                        let unit = bounds.size.width / 64.;
                        let mut part = |x: f32, y: f32, w: f32, h: f32, r: f32, color| {
                            let point = point(
                                unit * (x * body.a as f32 + body.tx as f32),
                                unit * (y * body.d as f32 + body.ty as f32),
                            );
                            window.paint_quad(
                                fill(
                                    Bounds::new(bounds.origin + point, size(unit * w, unit * h)),
                                    rgb(color),
                                )
                                .corner_radii(unit * r),
                            );
                        };
                        let tint = if proposal { 0x86e0b9 } else { 0x7cc5ff };
                        part(30., 7., 4., 12., 2., tint);
                        part(27., 3., 10., 10., 5., 0xffcb78);
                        part(9., 16., 46., 37., 14., tint);
                        part(4., 28., 7., 15., 3., tint);
                        part(53., 28., 7., 15., 3., tint);
                        part(14., 22., 36., 23., 9., 0x102844);
                        for x in [21., 37.] {
                            part(x, 33. - 6. * eyes, 6., 12. * eyes, 3., 0xdef5ff);
                        }
                        if proposal {
                            part(39., 39., 23., 23., 12., 0x126dd9);
                            part(44., 49., 13., 3., 1., 0xffffff);
                            part(49., 44., 3., 13., 1., 0xffffff);
                        } else {
                            part(17., 51., 10., 6., 3., tint);
                            part(37., 51., 10., 6., 3., tint);
                        }
                    },
                )
                .size_full(),
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::{RIG, State};
    #[test]
    fn native_character_moves_and_changes_pose_for_approvals() {
        let sample = |state, t| RIG.evaluate_frame(state, t);
        assert_ne!(sample(State::Creating, 0.), sample(State::Creating, 0.4));
        assert_ne!(sample(State::NeedsYou, 0.9), sample(State::Idle, 0.9));
        assert!(sample(State::Idle, 2.53)[1].affine.d < 0.2);
    }
}
