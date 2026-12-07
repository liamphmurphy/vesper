//! Scenes for the person-facing features that arrived after the web port: mail, sheets,
//! calendar, meetings, the Co-Pilot browser, context recall, the war room, the eval lab, Deep
//! Reader and skills, and for a command running in another machine. Each plays the same 4.8s
//! story as the scenes before it, and rests on its finished picture under Reduce Motion.

use super::tools::{arrive_keys, draw_keys, pop_at};
use super::*;

pub(super) fn definitions() -> Vec<ScSceneDefinition> {
    vec![mail(), sheets(), calendar(), meeting(), copilot(), recall()]
}

/// A line that draws itself left to right from `start` (story fraction) over `span`.
pub(super) fn drawn_line(
    d: impl Into<String>,
    name: &str,
    start: f64,
    span: f64,
    style: ScStyle,
) -> ScNode {
    path(
        d,
        style.with_path_length_one().with_animation(story_e(
            name,
            E::EaseInOut,
            draw_keys(start, start + span),
        )),
    )
}

/// Children that pop in (overshooting) at `start`.
pub(super) fn pop_in(name: &str, start: f64, children: Vec<ScNode>) -> ScNode {
    center_group(story(name, pop_at(start, 1.25, 0.88)), children)
}

/// Children that fade and slide in by (`dx`, `dy`) at `start`.
pub(super) fn slide_in(
    name: &str,
    start: f64,
    dx: f64,
    dy: f64,
    span: f64,
    children: Vec<ScNode>,
) -> ScNode {
    anim_group(
        story(name, arrive_keys(dx, dy, Some(start), start + span, 0.88)),
        children,
    )
}

fn mail() -> ScSceneDefinition {
    let body = || ScStyle::line().with_stroke_width(1.5);
    let mut nodes = vec![
        // The letter is drawn first so the envelope's front hides it until it rises.
        anim_group(
            story(
                "scene-ml-letter",
                vec![
                    kf(0.0).ty(14.0),
                    kf(0.04).ty(14.0),
                    kf(0.22).id(),
                    kf(0.88).id(),
                    kf(1.0).ty(14.0),
                ],
            ),
            vec![
                rect(30.0, 6.0, 32.0, 26.0, 2.0, ScStyle::paper()),
                drawn_line("M35 12H55", "scene-ml-l0", 0.2, 0.1, ScStyle::line_accent()),
                drawn_line("M35 18H52", "scene-ml-l1", 0.28, 0.1, body()),
                drawn_line("M35 24H49", "scene-ml-l2", 0.36, 0.1, body()),
            ],
        ),
        rect(24.0, 26.0, 44.0, 24.0, 2.5, ScStyle::paper()),
        path("M24 27L46 40L68 27", body().round_join()),
    ];
    for (i, (y, dot, end)) in [
        (10.0, C::Accent, 114.0),
        (22.0, C::StateProgress, 108.0),
        (34.0, C::StateDone, 112.0),
    ]
    .into_iter()
    .enumerate()
    {
        nodes.push(slide_in(
            &format!("scene-ml-r{i}"),
            0.46 + i as f64 * 0.08,
            -10.0,
            0.0,
            0.1,
            vec![
                rect(78.0, y, 40.0, 9.0, 2.0, ScStyle::paper()),
                circle(83.0, y + 4.5, 2.0, ScStyle::fill(dot)),
                path(format!("M88 {}H{}", fmt(y + 4.5), fmt(end - 6.0)), body()),
            ],
        ));
    }
    nodes.push(pop_in("scene-ml-ok", 0.72, done_badge(118.0, 46.0)));
    scene("mail", nodes)
}

fn sheets() -> ScSceneDefinition {
    let columns = [22.0, 44.0, 66.0, 88.0];
    let rows_y = [25.0, 34.0, 43.0];
    let widths = [12.0, 9.0, 11.0, 8.0];
    let mut nodes = vec![
        rect(22.0, 4.0, 88.0, 8.0, 2.0, ScStyle::paper()),
        text(28.0, 10.2, "fx", 5.5, C::Accent),
        path(
            "M33 5.5V10.5",
            ScStyle::line().with_stroke_width(1.0).with_opacity(0.5),
        ),
        drawn_line("M37 8H78", "scene-sh-fx", 0.5, 0.1, ScStyle::line_accent()),
        rect(22.0, 16.0, 88.0, 36.0, 2.0, ScStyle::paper()),
        rect(
            22.5,
            16.5,
            87.0,
            8.5,
            1.5,
            ScStyle::accent().with_fill_opacity(0.18),
        ),
        path(
            "M44 16V52 M66 16V52 M88 16V52 M22 25H110 M22 34H110 M22 43H110",
            ScStyle::line().with_stroke_width(1.0).with_opacity(0.35),
        ),
        path(
            "M27 20.5H38 M49 20.5H60 M71 20.5H80 M93 20.5H104",
            ScStyle::line_accent()
                .with_stroke_width(1.5)
                .with_opacity(0.7),
        ),
    ];
    for (i, y) in rows_y.into_iter().enumerate() {
        // The last row leaves its last cell empty for the sum.
        let cells = if i == rows_y.len() - 1 {
            &columns[..columns.len() - 1]
        } else {
            &columns[..]
        };
        let d = cells
            .iter()
            .enumerate()
            .map(|(c, &x)| {
                format!(
                    "M{} {}H{}",
                    fmt(x + 5.0),
                    fmt(y + 4.5),
                    fmt(x + 5.0 + widths[(c + i) % 4])
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        nodes.push(slide_in(
            &format!("scene-sh-r{i}"),
            0.04 + i as f64 * 0.08,
            0.0,
            0.0,
            0.08,
            vec![path(d, ScStyle::line().with_stroke_width(1.5))],
        ));
    }
    nodes.extend([
        pop_in(
            "scene-sh-sum",
            0.58,
            vec![
                rect(89.0, 44.0, 20.0, 7.0, 1.5, ScStyle::done()),
                path(
                    "M94 47.5H104",
                    ScStyle::stroke(C::Surface, 1.5).with_line_cap(ScLineCap::Round),
                ),
            ],
        ),
        rect(
            22.0,
            43.0,
            22.0,
            9.0,
            1.5,
            ScStyle::stroke(C::Accent, 1.5)
                .with_animation(story_e(
                    "scene-sh-sel",
                    E::EaseInOut,
                    vec![
                        kf(0.0).tx(0.0).opacity(0.0),
                        kf(0.24).tx(0.0).opacity(0.0),
                        kf(0.28).tx(0.0).opacity(1.0),
                        kf(0.36).tx(22.0).opacity(1.0),
                        kf(0.44).tx(44.0).opacity(1.0),
                        kf(0.52).tx(66.0).opacity(1.0),
                        kf(0.88).tx(66.0).opacity(1.0),
                        kf(1.0).tx(66.0).opacity(0.0),
                    ],
                ))
                .with_base_transform(ScTransform {
                    tx: 66.0,
                    ..ScTransform::IDENTITY
                }),
        ),
    ]);
    scene("sheets", nodes)
}

fn calendar() -> ScSceneDefinition {
    let event = || ScStyle::accent().with_fill_opacity(0.5);
    let headers = (0..5)
        .map(|i| {
            let i = f64::from(i);
            format!("M{} 11.5H{}", fmt(22.0 + i * 20.0), fmt(30.0 + i * 20.0))
        })
        .collect::<Vec<_>>()
        .join(" ");
    scene(
        "calendar",
        vec![
            rect(16.0, 6.0, 100.0, 44.0, 3.0, ScStyle::paper()),
            path(headers, ScStyle::line().with_stroke_width(1.5)),
            path(
                "M16 17H116 M36 17V50 M56 17V50 M76 17V50 M96 17V50",
                ScStyle::line().with_stroke_width(1.0).with_opacity(0.35),
            ),
            rect(18.5, 20.0, 15.0, 10.0, 2.0, event()),
            rect(38.5, 31.0, 15.0, 13.0, 2.0, event()),
            rect(58.5, 21.0, 15.0, 8.0, 2.0, event()),
            rect(98.5, 24.0, 15.0, 15.0, 2.0, event()),
            rect(
                78.5,
                29.0,
                15.0,
                15.0,
                2.0,
                // The free slot pulses until the new event fills it, so it has no resting frame.
                ScStyle::stroke(C::StateProgress, 1.3)
                    .with_dash(&[2.0, 2.0])
                    .with_opacity(0.0)
                    .with_animation(story(
                        "scene-cal-slot",
                        vec![
                            kf(0.0).opacity(0.0),
                            kf(0.04).opacity(0.0),
                            kf(0.1).opacity(1.0),
                            kf(0.18).opacity(0.35),
                            kf(0.26).opacity(1.0),
                            kf(0.32).opacity(0.0),
                            kf(1.0).opacity(0.0),
                        ],
                    )),
            ),
            pop_in(
                "scene-cal-ev",
                0.3,
                vec![rect(78.5, 29.0, 15.0, 15.0, 2.0, ScStyle::warm())],
            ),
            anim_group(
                story(
                    "scene-cal-pin",
                    vec![
                        kf(0.0).ty(-12.0).opacity(0.0),
                        kf(0.44).ty(-12.0).opacity(0.0),
                        kf(0.54).id().opacity(1.0),
                        kf(0.58).ty(-2.0).opacity(1.0),
                        kf(0.62).id().opacity(1.0),
                        kf(0.88).id().opacity(1.0),
                        kf(1.0).opacity(0.0),
                    ],
                ),
                vec![
                    path(
                        "M86 37c-4-5-6-7-6-10a6 6 0 0 1 12 0c0 3-2 5-6 10z",
                        ScStyle::accent(),
                    ),
                    circle(86.0, 27.0, 2.0, ScStyle::fill(C::Surface)),
                ],
            ),
        ],
    )
}

fn meeting_speaker(cy: f64, tone: ScColorToken, ring: &str, from: f64, to: f64) -> Vec<ScNode> {
    vec![
        circle(
            20.0,
            cy,
            10.5,
            ScStyle::stroke(tone, 1.5).with_animation(story(
                ring,
                vec![
                    kf(0.0).opacity(0.0),
                    kf(from).opacity(0.0),
                    kf(from + 0.04).opacity(1.0),
                    kf(to).opacity(1.0),
                    kf(to + 0.04).opacity(0.0),
                    kf(1.0).opacity(0.0),
                ],
            )),
        ),
        circle(20.0, cy, 8.0, ScStyle::paper().with_stroke(tone, 1.3)),
        circle(20.0, cy - 2.0, 2.4, ScStyle::fill(tone)),
        path(
            format!("M15.5 {}a4.5 3.8 0 0 1 9 0", fmt(cy + 5.0)),
            ScStyle::stroke(tone, 1.4).with_line_cap(ScLineCap::Round),
        ),
    ]
}

fn meeting_wave(name: &str, xs: [f64; 3], direction: ScDirection) -> ScNode {
    group(
        ScStyle::none()
            .with_origin(ScTransformOrigin::Point { x: 0.0, y: 28.0 })
            .with_animation(
                anim(
                    name,
                    0.9,
                    E::EaseInOut,
                    vec![kf(0.0).sy(0.35), kf(1.0).sy(1.0)],
                )
                .direction(direction),
            ),
        xs.iter()
            .map(|&x| rect(x, 20.0, 3.0, 16.0, 1.5, ScStyle::accent()))
            .collect(),
    )
}

fn meeting() -> ScSceneDefinition {
    let body = || ScStyle::line().with_stroke_width(1.5);
    let mut nodes = meeting_speaker(16.0, C::Accent, "scene-mt-s0", 0.02, 0.4);
    nodes.extend(meeting_speaker(
        40.0,
        C::StateDone,
        "scene-mt-s1",
        0.42,
        0.8,
    ));
    nodes.extend([
        meeting_wave("scene-mt-wa", [40.0, 52.0, 64.0], ScDirection::Alternate),
        meeting_wave(
            "scene-mt-wb",
            [46.0, 58.0, 70.0],
            ScDirection::AlternateReverse,
        ),
        rect(80.0, 6.0, 42.0, 44.0, 3.0, ScStyle::paper()),
        circle(86.0, 14.0, 2.0, ScStyle::accent()),
        drawn_line("M91 14H116", "scene-mt-t0", 0.06, 0.3, body()),
        circle(86.0, 24.0, 2.0, ScStyle::done()),
        drawn_line("M91 24H112", "scene-mt-t1", 0.46, 0.3, body()),
        slide_in(
            "scene-mt-ai",
            0.68,
            -6.0,
            0.0,
            0.1,
            vec![
                rect(
                    84.0,
                    37.0,
                    6.0,
                    6.0,
                    1.5,
                    ScStyle::stroke(C::StateProgress, 1.3),
                ),
                path("M94 40H114", body()),
            ],
        ),
        pop_in(
            "scene-mt-ok",
            0.78,
            vec![
                rect(84.0, 37.0, 6.0, 6.0, 1.5, ScStyle::done()),
                path("M85.4 40.1l1.3 1.3 2.4-2.6", check_stroke(1.2)),
            ],
        ),
    ]);
    scene("meeting", nodes)
}

/// `copilot`, the Co-Pilot browser.
fn copilot() -> ScSceneDefinition {
    let marks = [
        (22.0, 17.0, 44.0, 10.0, "1"),
        (22.0, 31.0, 30.0, 13.0, "2"),
        (72.0, 17.0, 38.0, 29.0, "3"),
    ];
    let mark_nodes = marks
        .into_iter()
        .flat_map(|(x, y, w, h, label)| {
            [
                rect(
                    x,
                    y,
                    w,
                    h,
                    2.0,
                    ScStyle::stroke(C::Accent, 1.0).with_dash(&[2.0, 1.5]),
                ),
                rect(x - 1.0, y - 3.0, 7.0, 6.0, 1.5, ScStyle::accent()),
                text(x + 2.5, y + 1.4, label, 4.6, C::Surface),
            ]
        })
        .collect();
    scene(
        "copilot",
        vec![
            rect(16.0, 4.0, 100.0, 48.0, 3.0, ScStyle::paper()),
            path(
                "M16 12H116",
                ScStyle::line().with_stroke_width(1.0).with_opacity(0.5),
            ),
            circle(21.0, 8.0, 1.3, ScStyle::muted()),
            circle(25.0, 8.0, 1.3, ScStyle::muted()),
            circle(29.0, 8.0, 1.3, ScStyle::muted()),
            rect(38.0, 6.0, 58.0, 4.0, 2.0, ScStyle::fill(C::SurfaceSunken)),
            path("M26 22H58", ScStyle::line().with_stroke_width(1.5)),
            rect(
                24.0,
                33.0,
                26.0,
                9.0,
                2.0,
                ScStyle::accent().with_fill_opacity(0.35),
            ),
            rect(74.0, 19.0, 34.0, 25.0, 2.0, ScStyle::fill(C::SurfaceSunken)),
            path(
                "M78 37l7-7 5 5 4-4 10 10",
                ScStyle::line().with_stroke_width(1.5).round_join(),
            ),
            anim_group(
                story(
                    "scene-cp-mk",
                    vec![
                        kf(0.0).opacity(0.0),
                        kf(0.02).opacity(0.0),
                        kf(0.1).opacity(1.0),
                        kf(0.88).opacity(1.0),
                        kf(1.0).opacity(0.0),
                    ],
                ),
                mark_nodes,
            ),
            rect(
                24.0,
                33.0,
                26.0,
                9.0,
                2.0,
                ScStyle::accent().with_animation(story(
                    "scene-cp-hit",
                    vec![
                        kf(0.0).opacity(0.0),
                        kf(0.52).opacity(0.0),
                        kf(0.56).opacity(1.0),
                        kf(0.88).opacity(1.0),
                        kf(1.0).opacity(0.0),
                    ],
                )),
            ),
            circle(
                37.0,
                37.5,
                7.0,
                ScStyle::stroke(C::Accent, 1.5)
                    .with_opacity(0.0)
                    .center()
                    .with_animation(story(
                        "scene-cp-rip",
                        vec![
                            kf(0.0).scale(0.3).opacity(0.0),
                            kf(0.52).scale(0.3).opacity(0.0),
                            kf(0.54).scale(0.4).opacity(1.0),
                            kf(0.66).scale(1.6).opacity(0.0),
                            kf(1.0).scale(1.6).opacity(0.0),
                        ],
                    )),
            ),
            pop_in("scene-cp-ok", 0.62, done_badge(58.0, 37.5)),
            // Cursor tip rests on the button it clicked; the story walks it there from the
            // corner via target 1.
            anim_group(
                story_e(
                    "scene-cp-cur",
                    E::EaseInOut,
                    vec![
                        kf(0.0).tx(64.0).ty(10.0),
                        kf(0.12).tx(64.0).ty(10.0),
                        kf(0.3).tx(8.0).ty(-15.0),
                        kf(0.38).tx(8.0).ty(-15.0),
                        kf(0.5).id(),
                        kf(0.88).id(),
                        kf(1.0).tx(64.0).ty(10.0),
                    ],
                ),
                vec![path(
                    "M37 37v9l2.6-2.4 3.6-.2z",
                    ScStyle::fill(C::Text).with_stroke(C::Surface, 0.6),
                )],
            ),
        ],
    )
}

/// `recall`, the context fabric.
fn recall() -> ScSceneDefinition {
    let sources = [
        (4.0, C::Accent),
        (17.0, C::StateDone),
        (30.0, C::StateProgress),
        (43.0, C::TextTertiary),
    ];
    let thread = |y: f64| format!("M30 {}C54 {} 56 28 80 28", fmt(y + 4.5), fmt(y + 4.5));
    let mut nodes: Vec<ScNode> = sources
        .iter()
        .map(|&(y, _)| {
            path(
                thread(y),
                ScStyle::line()
                    .with_stroke_width(1.2)
                    .with_dash(&[2.0, 2.5])
                    .with_opacity(0.4),
            )
        })
        .collect();
    for (i, &(y, tone)) in sources.iter().enumerate() {
        nodes.push(drawn_line(
            thread(y),
            &format!("scene-rc-l{i}"),
            0.04 + i as f64 * 0.08,
            0.16,
            ScStyle::stroke(tone, 1.6).with_line_cap(ScLineCap::Round),
        ));
    }
    for &(y, tone) in &sources {
        nodes.extend([
            rect(12.0, y, 18.0, 9.0, 2.0, ScStyle::paper()),
            circle(16.5, y + 4.5, 2.0, ScStyle::fill(tone)),
            path(
                format!("M20.5 {}H26", fmt(y + 4.5)),
                ScStyle::line().with_stroke_width(1.4),
            ),
        ]);
    }
    nodes.push(rect(
        80.0,
        10.0,
        38.0,
        36.0,
        3.0,
        ScStyle::paper().with_stroke(C::Accent, 1.5),
    ));
    for (i, (y, end)) in [(19.0, 112.0), (27.0, 106.0), (35.0, 110.0)]
        .into_iter()
        .enumerate()
    {
        let d = format!("M86 {}H{}", fmt(y), fmt(end));
        nodes.extend([
            path(d.clone(), ScStyle::line().with_stroke_width(1.5)),
            drawn_line(
                d,
                &format!("scene-rc-h{i}"),
                0.24 + i as f64 * 0.1,
                0.1,
                ScStyle::line_accent(),
            ),
        ]);
    }
    nodes.push(pop_in("scene-rc-ok", 0.6, done_badge(118.0, 11.0)));
    scene("recall", nodes)
}
