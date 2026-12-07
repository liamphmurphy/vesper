//! The rest of the feature scenes: the war room, the eval lab, Deep Reader, skills and machines.

use super::features::{drawn_line, pop_in, slide_in};
use super::*;

pub(super) fn definitions() -> Vec<ScSceneDefinition> {
    vec![war_room(), eval(), reader(), skills(), machine()]
}

fn war_room() -> ScSceneDefinition {
    let seats = [30.0, 66.0, 102.0];
    let mut nodes: Vec<ScNode> = seats
        .iter()
        .flat_map(|&cx| {
            [
                circle(cx, 10.0, 6.0, ScStyle::paper().with_stroke(C::Accent, 1.2)),
                circle(cx, 8.5, 1.8, ScStyle::accent()),
                path(
                    format!("M{} 14a3 2.6 0 0 1 6 0", fmt(cx - 3.0)),
                    ScStyle::line_accent().with_stroke_width(1.2),
                ),
            ]
        })
        .collect();
    for (i, cx) in seats.into_iter().enumerate() {
        nodes.push(slide_in(
            &format!("scene-wr-p{i}"),
            0.04 + i as f64 * 0.07,
            0.0,
            -6.0,
            0.08,
            vec![
                rect(cx - 7.0, 20.0, 14.0, 16.0, 2.0, ScStyle::paper()),
                path(
                    format!(
                        "M{} 25H{} M{} 29H{} M{} 33H{}",
                        fmt(cx - 4.0),
                        fmt(cx + 4.0),
                        fmt(cx - 4.0),
                        fmt(cx + 2.0),
                        fmt(cx - 4.0),
                        fmt(cx + 3.0)
                    ),
                    ScStyle::line().with_stroke_width(1.2),
                ),
            ],
        ));
    }
    nodes.push(path(
        "M38 27Q48 20 58 27 M74 27Q84 20 94 27",
        ScStyle::stroke(C::StateProgress, 1.4)
            .with_line_cap(ScLineCap::Round)
            .with_dash(&[2.0, 2.0])
            .with_animation(story(
                "scene-wr-x",
                vec![
                    kf(0.0).opacity(0.0),
                    kf(0.26).opacity(0.0),
                    kf(0.3).opacity(1.0),
                    kf(0.42).opacity(0.3),
                    kf(0.48).opacity(1.0),
                    kf(0.88).opacity(1.0),
                    kf(1.0).opacity(0.0),
                ],
            )),
    ));
    for d in ["M30 37Q30 46 55 47", "M66 37V42", "M102 37Q102 46 77 47"] {
        nodes.push(drawn_line(
            d,
            "scene-wr-s",
            0.52,
            0.12,
            ScStyle::line_done().with_stroke_width(1.4),
        ));
    }
    let mut verdict = vec![
        rect(
            55.0,
            42.0,
            22.0,
            10.0,
            2.0,
            ScStyle::paper().with_stroke(C::StateDone, 1.4),
        ),
        path("M60 47H72", ScStyle::line_done().with_stroke_width(1.5)),
    ];
    verdict.extend(done_badge(80.0, 42.0));
    nodes.push(pop_in("scene-wr-v", 0.64, verdict));
    scene("war-room", nodes)
}

fn eval_bar(
    name: &str,
    y: f64,
    width: f64,
    fill: ScColorToken,
    midway: f64,
    finish: f64,
) -> ScNode {
    rect(
        30.0,
        y,
        width,
        8.0,
        4.0,
        ScStyle::fill(fill).left_center().with_animation(story(
            name,
            vec![
                kf(0.0).sx(0.08).sy(1.0),
                kf(0.04).sx(0.08).sy(1.0),
                kf(0.24).sx(midway).sy(1.0),
                kf(finish).id(),
                kf(0.88).id(),
                kf(1.0).sx(0.08).sy(1.0),
            ],
        )),
    )
}

fn eval_case_x(i: usize) -> f64 {
    34.0 + i as f64 * 9.0
}

fn eval() -> ScSceneDefinition {
    let mut nodes = vec![
        text(22.0, 19.5, "A", 7.0, C::TextTertiary),
        text(22.0, 33.5, "B", 7.0, C::TextTertiary),
        rect(30.0, 13.0, 76.0, 8.0, 4.0, ScStyle::fill(C::SurfaceSunken)),
        rect(30.0, 27.0, 76.0, 8.0, 4.0, ScStyle::fill(C::SurfaceSunken)),
        eval_bar("scene-ev-a", 13.0, 52.0, C::Accent, 0.85, 0.5),
        eval_bar("scene-ev-b", 27.0, 70.0, C::StateDone, 0.45, 0.58),
        pop_in("scene-ev-w", 0.62, done_badge(110.0, 31.0)),
    ];
    nodes.extend((0..8).map(|i| {
        circle(
            eval_case_x(i),
            46.0,
            2.4,
            ScStyle::stroke(C::BorderStrong, 1.2),
        )
    }));
    // Cases resolve in two batches; one regresses (warm) in the first.
    let batches = [
        [C::StateDone, C::StateDone, C::StateProgress, C::StateDone],
        [C::StateDone, C::StateDone, C::StateDone, C::StateDone],
    ];
    for (batch, tones) in batches.into_iter().enumerate() {
        let dots = tones
            .into_iter()
            .enumerate()
            .map(|(j, tone)| circle(eval_case_x(batch * 4 + j), 46.0, 2.4, ScStyle::fill(tone)))
            .collect();
        nodes.push(slide_in(
            &format!("scene-ev-d{batch}"),
            0.2 + batch as f64 * 0.2,
            0.0,
            0.0,
            0.06,
            dots,
        ));
    }
    scene("eval", nodes)
}

fn reader_highlight(name: &str, y: f64, width: f64, fill: ScColorToken, start: f64) -> ScNode {
    rect(
        33.0,
        y - 2.5,
        width,
        5.0,
        1.0,
        ScStyle::fill(fill)
            .with_fill_opacity(0.45)
            .left_center()
            .with_animation(story_e(
                name,
                E::EaseInOut,
                vec![
                    kf(0.0).sx(0.0).sy(1.0),
                    kf(start).sx(0.0).sy(1.0),
                    kf(start + 0.18).id(),
                    kf(0.88).id(),
                    kf(1.0).sx(0.0).sy(1.0),
                ],
            )),
    )
}

/// `reader`, Deep Reader.
fn reader() -> ScSceneDefinition {
    scene(
        "reader",
        vec![
            rect(28.0, 4.0, 56.0, 48.0, 2.0, ScStyle::paper()),
            reader_highlight("scene-rd-h0", 18.0, 42.0, C::StateProgress, 0.06),
            reader_highlight("scene-rd-h1", 30.0, 38.0, C::Accent, 0.32),
            path(
                "M34 12H78 M34 18H74 M34 24H78 M34 30H70 M34 36H78 M34 42H66",
                ScStyle::line().with_stroke_width(1.5).with_opacity(0.85),
            ),
            drawn_line(
                "M72 30H90",
                "scene-rd-c",
                0.52,
                0.08,
                ScStyle::line_accent().with_stroke_width(1.2),
            ),
            slide_in(
                "scene-rd-n",
                0.58,
                -6.0,
                0.0,
                0.1,
                vec![
                    rect(
                        90.0,
                        22.0,
                        32.0,
                        18.0,
                        2.0,
                        ScStyle::paper().with_stroke(C::Accent, 1.3),
                    ),
                    path(
                        "M95 28.5H117 M95 33.5H110",
                        ScStyle::line().with_stroke_width(1.4),
                    ),
                ],
            ),
        ],
    )
}

fn skills() -> ScSceneDefinition {
    let chips_y = [8.0, 23.0, 38.0];
    let mut nodes: Vec<ScNode> = chips_y
        .iter()
        .map(|&y| {
            drawn_line(
                format!("M42 {}C52 {} 52 28 60 28", fmt(y + 4.5), fmt(y + 4.5)),
                "scene-sk-l",
                0.04,
                0.16,
                ScStyle::line().with_stroke_width(1.3),
            )
        })
        .collect();
    for y in chips_y {
        nodes.extend([
            rect(12.0, y, 30.0, 9.0, 2.0, ScStyle::paper()),
            path(
                format!("M17 {}H32", fmt(y + 4.5)),
                ScStyle::line().with_stroke_width(1.4),
            ),
        ]);
    }
    nodes.extend([
        circle(37.0, 27.5, 2.2, ScStyle::warm()),
        rect(
            60.0,
            6.0,
            48.0,
            44.0,
            3.0,
            ScStyle::paper().with_stroke(C::Accent, 1.5),
        ),
        path("M66 13H88", ScStyle::line_accent().with_stroke_width(2.0)),
    ]);
    for (i, (y, end)) in [(22.0, 100.0), (31.0, 96.0), (40.0, 98.0)]
        .into_iter()
        .enumerate()
    {
        nodes.push(slide_in(
            &format!("scene-sk-r{i}"),
            0.24 + i as f64 * 0.1,
            -4.0,
            0.0,
            0.08,
            vec![
                circle(68.0, y, 3.0, ScStyle::accent()),
                text(68.0, y + 1.5, &(i + 1).to_string(), 4.2, C::Surface),
                path(
                    format!("M74 {}H{}", fmt(y), fmt(end)),
                    ScStyle::line().with_stroke_width(1.4),
                ),
            ],
        ));
    }
    nodes.push(path(
        sparkle_path(108.0, 8.0, 5.5),
        ScStyle::warm()
            .center()
            .with_animation(story(
                "scene-sk-sp",
                vec![
                    kf(0.0).rot(0.0).scale(0.0),
                    kf(0.56).rot(0.0).scale(0.0),
                    kf(0.62).rot(45.0).scale(1.3),
                    kf(0.66).rot(90.0).scale(1.0),
                    kf(0.88).rot(90.0).scale(1.0),
                    kf(1.0).rot(90.0).scale(0.0),
                ],
            ))
            .with_base_transform(ScTransform {
                rot: 90.0,
                ..ScTransform::IDENTITY
            }),
    ));
    scene("skills", nodes)
}

/// `machine`: the host links to a machine (a VM, container or remote host) that powers on,
/// boots, and runs the command at its prompt.
fn machine() -> ScSceneDefinition {
    let prompt_rows = [(15.0, 82.0), (22.0, 94.0), (29.0, 72.0)];
    let mut nodes = vec![
        rect(12.0, 19.0, 16.0, 12.0, 2.0, ScStyle::paper()),
        path(
            "M15.5 23.5H24.5 M15.5 27H21.5",
            ScStyle::line().with_stroke_width(1.2),
        ),
        drawn_line(
            "M28 25H36",
            "scene-mc-link",
            0.02,
            0.06,
            ScStyle::line_accent().with_stroke_width(1.5),
        ),
        path("M67 43h10l2 6H65z", ScStyle::paper()),
        path("M56 50.5H88", ScStyle::line()),
        rect(36.0, 3.0, 72.0, 40.0, 4.0, ScStyle::paper()),
        rect(41.0, 8.0, 62.0, 28.0, 2.0, ScStyle::fill(C::SurfaceSunken)),
        circle(101.0, 39.5, 1.4, ScStyle::muted()),
        pop_in(
            "scene-mc-led",
            0.04,
            vec![circle(101.0, 39.5, 1.4, ScStyle::done())],
        ),
        // Booting: a power glyph over a filling bar, gone once the prompt appears.
        group(
            ScStyle::none().with_opacity(0.0).with_animation(story(
                "scene-mc-boot",
                vec![
                    kf(0.0).opacity(0.0),
                    kf(0.06).opacity(0.0),
                    kf(0.1).opacity(1.0),
                    kf(0.4).opacity(1.0),
                    kf(0.45).opacity(0.0),
                    kf(1.0).opacity(0.0),
                ],
            )),
            vec![
                path(
                    "M69.4 14.6a4.2 4.2 0 1 0 5.2 0M72 12.6v4.4",
                    ScStyle::line_accent().with_stroke_width(1.5),
                ),
                rect(56.0, 26.0, 32.0, 3.0, 1.5, ScStyle::fill(C::BorderSubtle)),
                rect(
                    56.0,
                    26.0,
                    32.0,
                    3.0,
                    1.5,
                    ScStyle::accent().left_center().with_animation(story_e(
                        "scene-mc-bar",
                        E::Linear,
                        vec![
                            kf(0.0).sx(0.0),
                            kf(0.1).sx(0.0),
                            kf(0.4).sx(1.0),
                            kf(1.0).sx(1.0),
                        ],
                    )),
                ),
            ],
        ),
    ];
    for (i, (y, end)) in prompt_rows.into_iter().enumerate() {
        let at = 0.46 + i as f64 * 0.1;
        let last = i == prompt_rows.len() - 1;
        let style = if last {
            ScStyle::line_done()
        } else {
            ScStyle::line()
        };
        nodes.extend([
            slide_in(
                &format!("scene-mc-p{i}"),
                at,
                -3.0,
                0.0,
                0.06,
                vec![path(
                    format!("M46 {}l2.4 2.2-2.4 2.2", fmt(y - 2.2)),
                    ScStyle::line_accent().with_stroke_width(1.3).round_join(),
                )],
            ),
            drawn_line(
                format!("M52 {}H{}", fmt(y), fmt(end)),
                &format!("scene-mc-l{i}"),
                at + 0.02,
                0.1,
                style.with_stroke_width(1.6),
            ),
        ]);
    }
    nodes.extend([
        rect(
            74.5,
            27.0,
            3.0,
            4.0,
            0.5,
            ScStyle::accent().with_animation(story_e(
                "scene-mc-cur",
                E::Linear,
                vec![
                    kf(0.0).opacity(0.0),
                    kf(0.78).opacity(0.0),
                    kf(0.79).opacity(1.0),
                    kf(0.83).opacity(1.0),
                    kf(0.84).opacity(0.0),
                    kf(0.87).opacity(0.0),
                    kf(0.88).opacity(1.0),
                    kf(1.0).opacity(0.0),
                ],
            )),
        ),
        pop_in("scene-mc-ok", 0.78, done_badge(106.0, 7.0)),
    ]);
    scene("machine", nodes)
}
