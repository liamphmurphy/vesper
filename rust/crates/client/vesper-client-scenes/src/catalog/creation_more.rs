//! The rest of the creation scenes: playgrounds, chat history, repositories, rendering and
//! finance.

use super::creation::pop_keys;
use super::*;

pub(super) fn definitions() -> Vec<ScSceneDefinition> {
    vec![
        playground(),
        chat_history(),
        repo_search(),
        repo_attach(),
        video_render(),
        audio_render(),
        finance(),
        finance_sort(),
    ]
}

fn playground() -> ScSceneDefinition {
    let step = |name: &str, start: Option<f64>, settle: f64| {
        let mut keys = vec![kf(0.0).ty(-8.0).opacity(0.0)];
        if let Some(start) = start {
            keys.push(kf(start).ty(-8.0).opacity(0.0));
        }
        keys.extend([
            kf(settle).id().opacity(1.0),
            kf(0.88).id().opacity(1.0),
            kf(1.0).opacity(0.0),
        ]);
        anim(name, 4.8, E::EaseOut, keys).both()
    };
    let pg1 = step("scene-pg-1", None, 0.1);
    let pg2 = step("scene-pg-2", Some(0.12), 0.22);
    let pg3 = step("scene-pg-3", Some(0.24), 0.34);
    let mut nodes = vec![
        rect(
            14.0,
            40.0,
            32.0,
            11.0,
            5.5,
            ScStyle::paper().with_animation(pg1.clone()),
        ),
        path(
            "M21 45.5H39",
            ScStyle::line().with_stroke_width(1.5).with_animation(pg1),
        ),
        rect(
            14.0,
            27.0,
            32.0,
            11.0,
            2.5,
            ScStyle::paper().with_animation(pg2.clone()),
        ),
        path(
            "M24 32.5l3 3 6-6",
            ScStyle::line_done()
                .with_stroke_width(1.5)
                .with_animation(pg2),
        ),
        rect(
            14.0,
            14.0,
            32.0,
            11.0,
            2.5,
            ScStyle::paper().with_animation(pg3.clone()),
        ),
        path("M27 16.5v6l5-3z", ScStyle::accent().with_animation(pg3)),
        path(
            "M48 19.5C58 19.5 58 28 68 28",
            ScStyle::line_accent()
                .with_path_length_one()
                .with_animation(
                    anim(
                        "scene-pg-link",
                        4.8,
                        E::EaseInOut,
                        vec![
                            kf(0.0).opacity(0.0).dash(1.0),
                            kf(0.36).opacity(0.0).dash(1.0),
                            kf(0.38).opacity(1.0),
                            kf(0.5).opacity(1.0).dash(0.0),
                            kf(0.88).opacity(1.0).dash(0.0),
                            kf(1.0).opacity(0.0).dash(0.0),
                        ],
                    )
                    .both(),
                ),
        ),
        rect(70.0, 6.0, 50.0, 44.0, 4.0, ScStyle::paper()),
        path(
            "M71 15H119",
            ScStyle::line()
                .with_stroke_width(1.0)
                .with_stroke_opacity(0.5),
        ),
    ];
    nodes.extend(
        [75.0, 79.0, 83.0]
            .iter()
            .map(|&cx| circle(cx, 10.5, 1.3, ScStyle::muted())),
    );
    nodes.extend([
        anim_group(
            anim(
                "scene-pg-page",
                4.8,
                E::EaseOut,
                vec![
                    kf(0.0).ty(3.0).opacity(0.0),
                    kf(0.5).ty(3.0).opacity(0.0),
                    kf(0.6).id().opacity(1.0),
                    kf(0.88).id().opacity(1.0),
                    kf(1.0).opacity(0.0),
                ],
            )
            .both(),
            vec![
                path(
                    "M76 22H108 M76 29H100",
                    ScStyle::line().with_stroke_width(1.5),
                ),
                rect(76.0, 36.0, 20.0, 7.0, 2.0, ScStyle::accent()),
            ],
        ),
        circle(
            114.0,
            10.5,
            2.4,
            ScStyle::stroke(C::StateDone, 1.0)
                .with_stroke_opacity(0.4)
                .center()
                .with_animation(
                    anim(
                        "scene-pg-ring",
                        4.8,
                        E::EaseOut,
                        vec![
                            kf(0.0).scale(1.0).opacity(0.0),
                            kf(0.64).scale(1.0).opacity(0.0),
                            kf(0.67).opacity(1.0),
                            kf(0.86).scale(2.8).opacity(0.0),
                            kf(1.0).scale(2.8).opacity(0.0),
                        ],
                    )
                    .both(),
                ),
        ),
        circle(
            114.0,
            10.5,
            2.4,
            ScStyle::done().center().with_animation(
                anim(
                    "scene-pg-live",
                    4.8,
                    E::EaseOut,
                    vec![
                        kf(0.0).scale(0.0),
                        kf(0.62).scale(0.0),
                        kf(0.68).scale(1.4),
                        kf(0.74).scale(1.0).opacity(1.0),
                        kf(0.88).scale(1.0).opacity(1.0),
                        kf(1.0).scale(1.0).opacity(0.0),
                    ],
                )
                .both(),
            ),
        ),
    ]);
    scene("playground", nodes)
}

/// A magnifying glass: a translucent lens ringed in accent, with its handle.
pub(super) fn lens(cx: f64, cy: f64, r: f64, handle: &str) -> Vec<ScNode> {
    vec![
        circle(
            cx,
            cy,
            r,
            ScStyle::fill(C::Surface)
                .with_fill_opacity(0.4)
                .with_stroke(C::Accent, 2.0),
        ),
        path(handle, ScStyle::line_accent()),
    ]
}

fn chat_history() -> ScSceneDefinition {
    let mut nodes = Vec::new();
    for (i, (x, y, w, tail)) in [
        (22.0, 4.0, 48.0, "M30 16l-4 5 9-5"),
        (62.0, 21.0, 48.0, "M102 33l4 5-9-5"),
        (22.0, 38.0, 40.0, ""),
    ]
    .into_iter()
    .enumerate()
    {
        let mut kids = Vec::new();
        if !tail.is_empty() {
            kids.push(path(tail, ScStyle::paper()));
        }
        kids.push(rect(x, y, w, 13.0, 6.5, ScStyle::paper()));
        kids.push(rect(
            x,
            y,
            w,
            13.0,
            6.5,
            ScStyle::accent().with_opacity(0.0).with_animation(
                anim(
                    "scene-history-hit",
                    3.96,
                    E::EaseInOut,
                    vec![
                        kf(0.0).opacity(0.0),
                        kf(0.06).opacity(0.3),
                        kf(0.18).opacity(0.3),
                        kf(0.3).opacity(0.0),
                        kf(1.0).opacity(0.0),
                    ],
                )
                .delayed(i as f64 * 1.32)
                .both(),
            ),
        ));
        kids.push(path(
            format!("M{} {}H{}", fmt(x + 7.0), fmt(y + 6.5), fmt(x + w - 12.0)),
            ScStyle::line().with_stroke_width(1.5),
        ));
        nodes.push(plain_group(kids));
    }
    nodes.push(anim_group(
        anim(
            "scene-history-lens",
            3.96,
            E::EaseInOut,
            vec![
                kf(0.0).id(),
                kf(0.18).id(),
                kf(0.33).tx(40.0).ty(17.0),
                kf(0.51).tx(40.0).ty(17.0),
                kf(0.66).tx(-4.0).ty(34.0),
                kf(0.84).tx(-4.0).ty(34.0),
                kf(1.0).id(),
            ],
        ),
        lens(46.0, 10.5, 7.0, "M51 15.5l5 5"),
    ));
    scene("chat-history", nodes)
}

fn repo_search() -> ScSceneDefinition {
    let mut nodes: Vec<ScNode> = [6.0, 22.0, 38.0]
        .iter()
        .map(|&y| rect(20.0, y, 84.0, 12.0, 2.5, ScStyle::paper()))
        .collect();
    nodes.extend([
        rect(
            20.0,
            22.0,
            84.0,
            12.0,
            2.5,
            ScStyle::accent()
                .with_opacity(0.3)
                .center()
                .with_animation(story(
                    "scene-rs-hit",
                    vec![
                        kf(0.0).opacity(0.0),
                        kf(0.24).opacity(0.0),
                        kf(0.3).opacity(0.3),
                        kf(0.9).opacity(0.3),
                        kf(1.0).opacity(0.0),
                    ],
                )),
        ),
        path(
            "M27 8.5h5v7h-5z M27 24.5h5v7h-5z M27 40.5h5v7h-5z",
            ScStyle::line_accent().with_stroke_width(1.3).round_join(),
        ),
        path(
            "M38 12H86 M38 28H74 M38 44H80",
            ScStyle::line().with_stroke_width(1.5),
        ),
        center_group(
            story("scene-rs-check", pop_keys(0.28, 0.33, 1.3, 0.36, 0.9)),
            done_badge(114.0, 28.0),
        ),
        center_group(
            story_e(
                "scene-rs-lens",
                E::EaseInOut,
                vec![
                    kf(0.0).id(),
                    kf(0.1).id(),
                    kf(0.22).ty(16.0),
                    kf(0.58).ty(16.0),
                    kf(0.7).ty(32.0),
                    kf(0.84).ty(32.0),
                    kf(1.0).id(),
                ],
            ),
            lens(80.0, 12.0, 6.0, "M84.4 16.4l4.4 4.4"),
        ),
    ]);
    scene("repo-search", nodes)
}

fn repo_attach() -> ScSceneDefinition {
    let mut nodes = vec![
        rect(14.0, 12.0, 30.0, 32.0, 3.0, ScStyle::paper()),
        rect(22.0, 19.0, 14.0, 17.0, 1.5, ScStyle::stroke(C::Accent, 1.5)),
        path("M25.5 19v17", ScStyle::line_accent().with_stroke_width(1.5)),
        path(
            "M48 28H80",
            ScStyle::line()
                .with_stroke_width(1.5)
                .with_dash(&[2.0, 3.0])
                .with_opacity(0.5),
        ),
    ];
    for wait in [0.0, 0.35, 0.7] {
        nodes.push(rect(
            46.0,
            24.0,
            6.0,
            8.0,
            1.2,
            ScStyle::accent().with_opacity(0.0).center().with_animation(
                story_e(
                    "scene-ra-chip",
                    E::EaseInOut,
                    vec![
                        kf(0.0).id().opacity(0.0),
                        kf(0.04).opacity(1.0),
                        kf(0.26).tx(30.0).opacity(1.0),
                        kf(0.3).tx(30.0).opacity(0.0),
                        kf(1.0).tx(30.0).opacity(0.0),
                    ],
                )
                .delayed(wait),
            ),
        ));
    }
    nodes.push(path(
        "M84 14h11l3 4h20v30H84z",
        ScStyle::paper().round_join(),
    ));
    for (i, (d, start)) in [
        ("M90 27H112", 0.34),
        ("M90 34H106", 0.40),
        ("M90 41H110", 0.46),
    ]
    .into_iter()
    .enumerate()
    {
        nodes.push(path(
            d,
            ScStyle::line()
                .with_stroke_width(1.5)
                .center()
                .with_animation(story(
                    &format!("scene-ra-f{i}"),
                    vec![
                        kf(0.0).tx(-4.0).opacity(0.0),
                        kf(start).tx(-4.0).opacity(0.0),
                        kf(start + 0.06).id().opacity(1.0),
                        kf(0.9).id().opacity(1.0),
                        kf(1.0).opacity(0.0),
                    ],
                )),
        ));
    }
    nodes.push(center_group(
        story("scene-ra-badge", pop_keys(0.56, 0.61, 1.3, 0.64, 0.9)),
        done_badge(118.0, 16.0),
    ));
    scene("repo-attach", nodes)
}

/// The progress bar along the bottom of the render scenes, filled by `full`.
fn render_bar(name: &str, full: f64) -> Vec<ScNode> {
    vec![
        path("M16 48H116", ScStyle::line().with_opacity(0.3)),
        path(
            "M16 48H116",
            ScStyle::line_accent().left_center().with_animation(story_e(
                name,
                E::Linear,
                vec![
                    kf(0.0).sx(0.0),
                    kf(0.04).sx(0.0),
                    kf(full).sx(1.0),
                    kf(0.9).sx(1.0),
                    kf(1.0).sx(1.0).opacity(0.0),
                ],
            )),
        ),
    ]
}

/// A bar that rises from `squash` to full height and `opacity` between `start` and `end`.
fn rise_keys(squash: f64, start: f64, end: f64, opacity: f64) -> Vec<Kf> {
    vec![
        kf(0.0).sy(squash).opacity(0.0),
        kf(start).sy(squash).opacity(0.0),
        kf(end).id().opacity(opacity),
        kf(0.86).id().opacity(opacity),
        kf(0.94).opacity(0.0),
        kf(1.0).opacity(0.0),
    ]
}

fn video_render() -> ScSceneDefinition {
    let mut nodes = vec![rect(16.0, 3.0, 100.0, 36.0, 3.0, ScStyle::paper())];
    for i in 0..12 {
        let x = 20.0 + f64::from(i) * 8.0;
        nodes.push(plain_group(vec![
            rect(x, 5.0, 4.0, 2.5, 0.6, ScStyle::fill(C::BorderStrong)),
            rect(x, 34.5, 4.0, 2.5, 0.6, ScStyle::fill(C::BorderStrong)),
        ]));
    }
    for (i, o) in [0.9, 0.6, 0.8, 0.5, 0.7, 0.95].into_iter().enumerate() {
        let x = 21.0 + i as f64 * 15.5;
        let s = 0.04 + i as f64 * 0.08;
        let e = 0.08 + i as f64 * 0.08;
        nodes.push(plain_group(vec![
            rect(x, 10.0, 13.5, 22.0, 1.5, ScStyle::empty()),
            rect(
                x,
                10.0,
                13.5,
                22.0,
                1.5,
                ScStyle::accent()
                    .with_opacity(o)
                    .center()
                    .with_animation(story(&format!("scene-vr-c{i}"), rise_keys(0.3, s, e, o))),
            ),
        ]));
    }
    nodes.extend(render_bar("scene-vr-bar", 0.5));
    nodes.push(center_group(
        story("scene-vr-badge", pop_keys(0.54, 0.59, 1.3, 0.62, 0.9)),
        vec![
            circle(66.0, 21.0, 8.5, ScStyle::done()),
            path("M63.5 16.5v9l7-4.5z", ScStyle::fill(C::Surface)),
        ],
    ));
    scene("video-render", nodes)
}

fn audio_render() -> ScSceneDefinition {
    let mut nodes = vec![rect(16.0, 3.0, 100.0, 36.0, 3.0, ScStyle::paper())];
    for (i, h) in [0.35, 0.6, 0.9, 0.5, 0.75, 1.0, 0.55, 0.8, 0.4, 0.65]
        .into_iter()
        .enumerate()
    {
        let b = i % 5;
        let s = 0.04 + b as f64 * 0.1;
        let e = 0.10 + b as f64 * 0.1;
        let x = 23.0 + i as f64 * 9.0;
        let y = 21.0 - h * 14.0;
        let height = h * 28.0;
        nodes.push(plain_group(vec![
            rect(x, y, 4.5, height, 2.0, ScStyle::empty()),
            rect(
                x,
                y,
                4.5,
                height,
                2.0,
                ScStyle::accent()
                    .center()
                    .with_animation(story(&format!("scene-au-b{b}"), rise_keys(0.2, s, e, 1.0))),
            ),
        ]));
    }
    nodes.extend(render_bar("scene-au-bar", 0.54));
    nodes.push(center_group(
        story("scene-au-badge", pop_keys(0.58, 0.63, 1.3, 0.66, 0.9)),
        vec![
            circle(104.0, 12.0, 7.5, ScStyle::done()),
            path("M101.8 8.5v7l5.6-3.5z", ScStyle::fill(C::Surface)),
        ],
    ));
    scene("audio-render", nodes)
}

fn finance() -> ScSceneDefinition {
    let mut nodes = vec![path("M22 49H102", ScStyle::line())];
    let opacities = [0.45, 0.6, 0.75, 1.0];
    for (i, h) in [16.0, 26.0, 20.0, 34.0].into_iter().enumerate() {
        let s = 0.04 + i as f64 * 0.08;
        let e = 0.18 + i as f64 * 0.08;
        nodes.push(rect(
            28.0 + i as f64 * 18.0,
            48.0 - h,
            12.0,
            h,
            2.0,
            ScStyle::accent()
                .with_opacity(opacities[i])
                .with_origin(ScTransformOrigin::CenterBottom)
                .with_animation(story(
                    &format!("scene-fin-b{i}"),
                    vec![
                        kf(0.0).sy(0.0),
                        kf(s).sy(0.0),
                        kf(e).sy(1.0).opacity(1.0),
                        kf(0.88).sy(1.0).opacity(1.0),
                        kf(1.0).opacity(0.0),
                    ],
                )),
        ));
    }
    nodes.extend([
        path(
            "M34 28L52 18L70 24L88 10",
            ScStyle::line_done()
                .round_join()
                .with_path_length_one()
                .center()
                .with_animation(story_e(
                    "scene-fin-line",
                    E::EaseInOut,
                    vec![
                        kf(0.0).opacity(1.0).dash(1.0),
                        kf(0.4).opacity(1.0).dash(1.0),
                        kf(0.62).opacity(1.0).dash(0.0),
                        kf(0.88).opacity(1.0).dash(0.0),
                        kf(1.0).opacity(0.0).dash(0.0),
                    ],
                )),
        ),
        center_group(
            story("scene-fin-coin", pop_keys(0.64, 0.69, 1.3, 0.72, 0.88)),
            vec![
                circle(112.0, 14.0, 8.0, ScStyle::warm()),
                text(112.0, 17.5, "$", 10.0, C::Surface),
            ],
        ),
    ]);
    scene("finance", nodes)
}

fn finance_sort() -> ScSceneDefinition {
    let mut nodes: Vec<ScNode> = [8.0, 22.0, 36.0]
        .iter()
        .map(|&y| {
            plain_group(vec![
                rect(12.0, y, 46.0, 10.0, 2.0, ScStyle::paper()),
                path(
                    format!("M16 {}H30", fmt(y + 5.0)),
                    ScStyle::line().with_stroke_width(1.5),
                ),
            ])
        })
        .collect();
    for (stroke, x) in [
        (C::Accent, 72.0),
        (C::StateDone, 92.0),
        (C::StateProgress, 112.0),
    ] {
        nodes.push(path(
            format!("M{} 32v16h16V32", fmt(x)),
            ScStyle::stroke(stroke, 2.0)
                .with_line_cap(ScLineCap::Round)
                .round_join(),
        ));
    }
    for (i, (fill, y, dx, dy)) in [
        (C::Accent, 10.0, 33.0, 31.0),
        (C::StateDone, 24.0, 53.0, 17.0),
        (C::StateProgress, 38.0, 73.0, 3.0),
    ]
    .into_iter()
    .enumerate()
    {
        nodes.push(rect(
            40.0,
            y,
            14.0,
            6.0,
            1.5,
            ScStyle::fill(fill).center().with_animation(
                story_e(
                    "scene-fs-chip",
                    E::EaseInOut,
                    vec![
                        kf(0.0).id().opacity(1.0),
                        kf(0.08).id().opacity(1.0),
                        kf(0.3).tx(dx * 0.55).ty(-5.0),
                        kf(0.52).tx(dx).ty(dy).opacity(1.0),
                        kf(0.72).tx(dx).ty(dy).opacity(1.0),
                        kf(0.82).tx(dx).ty(dy).opacity(0.0),
                        kf(1.0).tx(dx).ty(dy).opacity(0.0),
                    ],
                )
                .delayed(i as f64 * 0.6),
            ),
        ));
    }
    scene("finance-sort", nodes)
}
