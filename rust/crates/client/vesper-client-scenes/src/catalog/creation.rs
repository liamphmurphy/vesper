//! The creation scenes: images, canvases, design, runs and workflows, connectors and secrets,
//! memory, playgrounds, chat history, repositories, rendering and finance.

use super::*;

pub(super) fn definitions() -> Vec<ScSceneDefinition> {
    vec![
        image(),
        canvas("canvas", false),
        canvas("canvas-comment", true),
        design(),
        runs(),
        workflow(),
        connector(),
        secret(),
        memory(),
        memory_save(),
    ]
}

/// The badge that pops in, overshooting to `peak`, at story fractions `start` < `top` < `settle`.
pub(super) fn pop_keys(start: f64, top: f64, peak: f64, settle: f64, hold: f64) -> Vec<Kf> {
    vec![
        kf(0.0).scale(0.0),
        kf(start).scale(0.0),
        kf(top).scale(peak),
        kf(settle).scale(1.0),
        kf(hold).scale(1.0),
        kf(1.0).scale(0.0),
    ]
}

/// `image`, which `image-view` aliases.
fn image() -> ScSceneDefinition {
    let colors = [
        C::BorderStrong,
        C::TextTertiary,
        C::Accent,
        C::Accent,
        C::TextTertiary,
        C::Accent,
        C::Accent,
        C::StateProgress,
        C::BorderStrong,
        C::StateDone,
        C::StateDone,
        C::StateDone,
    ];
    let mut nodes = vec![rect(30.0, 4.0, 72.0, 48.0, 5.0, ScStyle::paper())];
    for (i, fill) in colors.into_iter().enumerate() {
        let delay = ((i * 5) % 12) as f64 * 0.08;
        let opacity = if i % 4 == 2 { 0.78 } else { 1.0 };
        nodes.push(rect(
            36.0 + (i % 4) as f64 * 15.5,
            9.0 + (i / 4) as f64 * 13.0,
            13.5,
            11.0,
            2.0,
            ScStyle::fill(fill).with_opacity(opacity).with_animation(
                anim(
                    "scene-tile",
                    3.2,
                    E::EaseOut,
                    vec![
                        kf(0.0).opacity(0.25),
                        kf(0.6).opacity(1.0),
                        kf(1.0).opacity(1.0),
                    ],
                )
                .delayed(delay)
                .both(),
            ),
        ));
    }
    ScSceneDefinition {
        kind: "image".to_string(),
        root_animation: Some(anim(
            "scene-focus",
            3.2,
            E::EaseOut,
            vec![kf(0.0).blur(3.0), kf(0.7).blur(0.0), kf(1.0).blur(0.0)],
        )),
        nodes,
    }
}

/// `canvas`, and `canvas-comment` with a pin dropped on it.
fn canvas(kind: &str, pin: bool) -> ScSceneDefinition {
    let mut nodes = vec![rect(30.0, 4.0, 72.0, 48.0, 3.0, ScStyle::paper())];
    for (i, d) in ["M42 14H70V32H42Z", "M84 22a8 8 0 1 0 .01 0", "M42 42H90"]
        .into_iter()
        .enumerate()
    {
        nodes.push(path(
            d,
            ScStyle::line_accent()
                .with_path_length_one()
                .with_animation(scene_link().delayed(i as f64 * 0.35)),
        ));
    }
    if pin {
        nodes.push(center_group(
            anim(
                "scene-pin",
                4.0,
                E::EaseOut,
                vec![
                    kf(0.0).ty(-10.0).opacity(0.0),
                    kf(0.4).ty(-10.0).opacity(0.0),
                    kf(0.52).id().opacity(1.0),
                    kf(0.58).ty(-2.0),
                    kf(0.64).id().opacity(1.0),
                    kf(0.9).id().opacity(1.0),
                    kf(1.0).id().opacity(0.0),
                ],
            )
            .both(),
            vec![path(
                "M92 20c-4-5-6-7-6-10a6 6 0 0 1 12 0c0 3-2 5-6 10z",
                ScStyle::warm(),
            )],
        ));
    }
    nodes.push(anim_group(
        anim(
            "scene-cursor",
            4.0,
            E::EaseInOut,
            vec![
                kf(0.0).tx(-28.0).ty(-18.0),
                kf(0.3).id(),
                kf(0.6).tx(14.0).ty(-2.0),
                kf(0.85).tx(20.0).ty(10.0),
                kf(1.0).tx(-28.0).ty(-18.0),
            ],
        ),
        vec![path("M70 32v9l2.6-2.4 3.6-.2z", ScStyle::fill(C::Text))],
    ));
    scene(kind, nodes)
}

/// `design`, which `design-view` aliases.
fn design() -> ScSceneDefinition {
    // A line that grows from its left end at `from`..`to`, holding `opacity`.
    let grow = |d: &str, style: ScStyle, name: &str, from: f64, to: f64, opacity: f64| {
        path(
            d,
            style.left_center().with_animation(story(
                name,
                vec![
                    kf(0.0).sx(0.0),
                    kf(from).sx(0.0),
                    kf(to).sx(1.0).opacity(opacity),
                    kf(0.88).sx(1.0).opacity(opacity),
                    kf(1.0).sx(1.0).opacity(0.0),
                ],
            )),
        )
    };
    let button = |x: f64, name: &str, start: f64, top: f64, settle: f64| {
        rect(
            x,
            40.0,
            20.0,
            7.0,
            2.0,
            ScStyle::accent()
                .center()
                .with_animation(story(name, pop_keys(start, top, 1.25, settle, 0.88))),
        )
    };
    let soft_line = || ScStyle::line().with_stroke_width(1.5).with_opacity(0.6);
    scene(
        "design",
        vec![
            rect(26.0, 4.0, 32.0, 48.0, 4.0, ScStyle::paper()),
            path(
                "M30 4H54a4 4 0 0 1 4 4V48a4 4 0 0 1-4 4H30a4 4 0 0 1-4-4V8a4 4 0 0 1 4-4z",
                ScStyle::line_accent()
                    .with_stroke_width(1.5)
                    .with_path_length_one()
                    .center()
                    .with_animation(story_e(
                        "scene-dz-sketch",
                        E::EaseInOut,
                        vec![
                            kf(0.0).opacity(1.0).dash(1.0),
                            kf(0.02).opacity(1.0).dash(1.0),
                            kf(0.2).opacity(1.0).dash(0.0),
                            kf(0.88).opacity(1.0).dash(0.0),
                            kf(1.0).opacity(0.0).dash(0.0),
                        ],
                    )),
            ),
            grow("M32 12H46", ScStyle::line(), "scene-dz-a0", 0.12, 0.18, 1.0),
            grow(
                "M32 19H52M32 25H48",
                soft_line(),
                "scene-dz-a1",
                0.16,
                0.22,
                0.6,
            ),
            button(32.0, "scene-dz-btn", 0.22, 0.26, 0.29),
            path(
                "M52 43.5C68 43.5 68 20 83 20",
                ScStyle::line_accent()
                    .with_stroke_width(1.6)
                    .with_path_length_one()
                    .center()
                    .with_animation(story_e(
                        "scene-dz-wire",
                        E::EaseInOut,
                        vec![
                            kf(0.0).opacity(0.0).dash(1.0),
                            kf(0.3).opacity(0.0).dash(1.0),
                            kf(0.31).opacity(1.0),
                            kf(0.46).opacity(1.0).dash(0.0),
                            kf(0.88).opacity(1.0).dash(0.0),
                            kf(1.0).opacity(0.0).dash(0.0),
                        ],
                    )),
            ),
            path(
                "M81 16.5l4 3.5-4 3.5z",
                ScStyle::accent().center().with_animation(story(
                    "scene-dz-head",
                    vec![
                        kf(0.0).scale(0.0),
                        kf(0.45).scale(0.0),
                        kf(0.48).scale(1.0),
                        kf(0.88).scale(1.0),
                        kf(1.0).scale(0.0),
                    ],
                )),
            ),
            rect(
                86.0,
                4.0,
                32.0,
                48.0,
                4.0,
                ScStyle::paper()
                    .with_stroke(C::Accent, 1.5)
                    .center()
                    .with_animation(story(
                        "scene-dz-frame",
                        vec![
                            kf(0.0).scale(0.85).opacity(0.0),
                            kf(0.44).scale(0.85).opacity(0.0),
                            kf(0.52).id().opacity(1.0),
                            kf(0.88).id().opacity(1.0),
                            kf(1.0).opacity(0.0),
                        ],
                    )),
            ),
            grow(
                "M92 12H106",
                ScStyle::line_accent(),
                "scene-dz-b0",
                0.52,
                0.58,
                1.0,
            ),
            grow(
                "M92 19H112M92 25H104",
                soft_line(),
                "scene-dz-b1",
                0.56,
                0.62,
                0.6,
            ),
            button(92.0, "scene-dz-b2", 0.62, 0.66, 0.69),
            path(
                sparkle_path(122.0, 12.0, 6.0),
                ScStyle::warm().center().with_animation(story(
                    "scene-dz-spark",
                    pop_keys(0.7, 0.75, 1.3, 0.78, 0.88),
                )),
            ),
            center_group(
                story_e(
                    "scene-dz-cur",
                    E::EaseInOut,
                    vec![
                        kf(0.0).tx(-60.0).ty(2.0).opacity(0.0),
                        kf(0.24).tx(-60.0).ty(2.0).opacity(0.0),
                        kf(0.28).tx(-60.0).ty(2.0).opacity(1.0),
                        kf(0.48).id().opacity(1.0),
                        kf(0.88).id().opacity(1.0),
                        kf(1.0).id().opacity(0.0),
                    ],
                ),
                vec![path("M104 36v9l2.6-2.4 3.6-.2z", ScStyle::fill(C::Text))],
            ),
        ],
    )
}

fn runs() -> ScSceneDefinition {
    let bar = anim(
        "scene-bar",
        3.0,
        E::EaseInOut,
        vec![kf(0.0).sx(0.15), kf(1.0).sx(1.0)],
    )
    .alternate();
    let nodes = [
        (6.0, 0.8, 2.6, C::Accent),
        (22.0, 0.5, 3.7, C::StateDone),
        (38.0, 0.68, 3.1, C::StateProgress),
    ]
    .into_iter()
    .map(|(y, rest, seconds, stroke)| {
        plain_group(vec![
            rect(18.0, y, 96.0, 12.0, 3.0, ScStyle::paper()),
            circle(26.0, y + 6.0, 2.4, ScStyle::fill(stroke)),
            path(
                format!("M34 {}H106", fmt(y + 6.0)),
                ScStyle::line().with_stroke_width(2.2).with_opacity(0.25),
            ),
            path(
                format!("M34 {}H106", fmt(y + 6.0)),
                ScStyle::line()
                    .with_stroke(stroke, 2.2)
                    .with_base_transform(ScTransform {
                        sx: rest,
                        ..ScTransform::IDENTITY
                    })
                    .left_center()
                    .with_animation(bar.clone().with_duration(seconds)),
            ),
        ])
    })
    .collect();
    scene("runs", nodes)
}

fn workflow() -> ScSceneDefinition {
    let mut nodes = vec![path(
        "M30 28C42 28 44 14 56 14 M30 28C42 28 44 42 56 42 M74 14C86 14 88 28 98 28 M74 42C86 42 88 28 98 28",
        ScStyle::line(),
    )];
    for (x, y, wait) in [
        (12.0, 22.0, 0.0),
        (56.0, 8.0, 0.5),
        (56.0, 36.0, 0.5),
        (98.0, 22.0, 1.0),
    ] {
        nodes.push(rect(
            x,
            y,
            18.0,
            12.0,
            3.0,
            ScStyle::accent().with_animation(
                anim(
                    "scene-light",
                    3.2,
                    E::EaseInOut,
                    vec![
                        kf(0.0).fill(C::BorderStrong),
                        kf(0.15).fill(C::Accent),
                        kf(0.6).fill(C::Accent),
                        kf(0.8).fill(C::BorderStrong),
                        kf(1.0).fill(C::BorderStrong),
                    ],
                )
                .delayed(wait)
                .both(),
            ),
        ));
    }
    scene("workflow", nodes)
}

fn connector() -> ScSceneDefinition {
    scene(
        "connector",
        vec![
            rect(
                24.0,
                19.0,
                26.0,
                18.0,
                4.0,
                ScStyle::accent().center().with_animation(scene_plug()),
            ),
            path(
                "M8 28H24M50 23H60M50 33H60",
                ScStyle::line_accent().with_animation(scene_plug()),
            ),
            rect(
                82.0,
                17.0,
                26.0,
                22.0,
                4.0,
                ScStyle::warm().with_fill_opacity(0.85),
            ),
            path("M108 28H124", ScStyle::line_accent()),
            path(
                "M64 23H82M64 33H82",
                ScStyle::line_accent()
                    .with_stroke_opacity(0.5)
                    .with_path_length_one()
                    .with_animation(scene_link()),
            ),
            circle(
                73.0,
                10.0,
                2.5,
                ScStyle::warm().center().with_animation(scene_node()),
            ),
            circle(
                66.0,
                47.0,
                2.0,
                ScStyle::accent()
                    .center()
                    .with_animation(scene_node().delayed(0.5)),
            ),
            circle(
                80.0,
                47.0,
                2.0,
                ScStyle::warm()
                    .center()
                    .with_animation(scene_node().delayed(1.0)),
            ),
        ],
    )
}

fn secret() -> ScSceneDefinition {
    scene(
        "secret",
        vec![
            anim_group(
                scene_plug(),
                vec![
                    circle(28.0, 29.0, 7.5, ScStyle::warm().with_fill_opacity(0.88)),
                    circle(28.0, 29.0, 2.5, ScStyle::fill(C::Surface)),
                    path("M36 29H58M49 29V35M55 29V34", ScStyle::line_accent()),
                ],
            ),
            path(
                "M62 29H82",
                ScStyle::line_accent()
                    .with_stroke_opacity(0.45)
                    .with_path_length_one()
                    .with_animation(scene_link()),
            ),
            path(
                "M89 23V17a7 7 0 0 1 14 0v6",
                ScStyle::line_accent().with_animation(anim(
                    "scene-sec-shackle",
                    2.4,
                    E::EaseInOut,
                    vec![
                        kf(0.0).id(),
                        kf(0.35).id(),
                        kf(0.55).ty(-3.0),
                        kf(0.75).ty(-3.0),
                        kf(1.0).id(),
                    ],
                )),
            ),
            rect(
                84.0,
                23.0,
                24.0,
                20.0,
                3.5,
                ScStyle::paper().with_stroke(C::Accent, 1.5),
            ),
            circle(
                96.0,
                33.0,
                2.6,
                ScStyle::warm()
                    .center()
                    .with_animation(scene_node().delayed(0.4)),
            ),
        ],
    )
}

fn memory() -> ScSceneDefinition {
    let mut nodes: Vec<ScNode> = [
        "M30 44L54 16",
        "M54 16L84 32",
        "M84 32L106 10",
        "M54 16L72 50",
        "M72 50L84 32",
    ]
    .into_iter()
    .enumerate()
    .map(|(i, d)| {
        path(
            d,
            ScStyle::line_accent()
                .with_stroke_opacity(0.6)
                .with_path_length_one()
                .with_animation(scene_link().delayed(i as f64 * 0.35)),
        )
    })
    .collect();
    let node = |cx: f64, cy: f64, r: f64, style: ScStyle, delay: Option<f64>| {
        let pulse = match delay {
            Some(delay) => scene_node().delayed(delay),
            None => scene_node(),
        };
        circle(cx, cy, r, style.center().with_animation(pulse))
    };
    nodes.extend([
        node(30.0, 44.0, 3.5, ScStyle::accent(), None),
        node(54.0, 16.0, 4.5, ScStyle::accent(), Some(0.3)),
        node(84.0, 32.0, 4.0, ScStyle::accent(), Some(0.6)),
        node(106.0, 10.0, 5.0, ScStyle::warm(), Some(0.9)),
        node(72.0, 50.0, 3.0, ScStyle::accent(), Some(1.2)),
    ]);
    scene("memory", nodes)
}

/// A link that draws itself after a beat, as in `memory-save` and the database scene.
pub(super) fn drawn_link(
    name: &str,
    hidden_until: f64,
    visible_at: f64,
    drawn_at: f64,
) -> ScAnimation {
    story_e(
        name,
        E::EaseInOut,
        vec![
            kf(0.0).opacity(0.0).dash(1.0),
            kf(hidden_until).opacity(0.0).dash(1.0),
            kf(visible_at).opacity(1.0),
            kf(drawn_at).opacity(1.0).dash(0.0),
            kf(0.88).opacity(1.0).dash(0.0),
            kf(1.0).opacity(0.0).dash(0.0),
        ],
    )
}

fn memory_save() -> ScSceneDefinition {
    let link = |d: &str, animation: ScAnimation| {
        path(
            d,
            ScStyle::line_accent()
                .with_stroke_width(1.6)
                .with_path_length_one()
                .center()
                .with_animation(animation),
        )
    };
    scene(
        "memory-save",
        vec![
            path(
                "M26 42L48 18L72 36L50 48Z",
                ScStyle::line().with_stroke_width(1.4).with_opacity(0.45),
            ),
            circle(26.0, 42.0, 3.2, ScStyle::accent().with_opacity(0.7)),
            circle(48.0, 18.0, 4.0, ScStyle::accent().with_opacity(0.85)),
            circle(72.0, 36.0, 3.8, ScStyle::accent().with_opacity(0.75)),
            circle(50.0, 48.0, 2.8, ScStyle::accent().with_opacity(0.6)),
            link(
                "M48 18L98 18",
                drawn_link("scene-ms-link0", 0.22, 0.24, 0.42),
            ),
            link("M72 36L98 18", drawn_link("scene-ms-link1", 0.3, 0.32, 0.5)),
            circle(
                98.0,
                18.0,
                6.0,
                ScStyle::warm().center().with_animation(story(
                    "scene-ms-node",
                    vec![
                        kf(0.0).tx(12.0).ty(-12.0).scale(0.3).opacity(0.0),
                        kf(0.04).tx(12.0).ty(-12.0).scale(0.3).opacity(0.0),
                        kf(0.18).scale(1.2).opacity(1.0),
                        kf(0.24).id().opacity(1.0),
                        kf(0.88).id().opacity(1.0),
                        kf(1.0).opacity(0.0),
                    ],
                )),
            ),
            path(
                sparkle_path(112.0, 10.0, 5.0),
                ScStyle::warm().center().with_animation(story(
                    "scene-ms-spark",
                    pop_keys(0.52, 0.58, 1.3, 0.62, 0.88),
                )),
            ),
        ],
    )
}
