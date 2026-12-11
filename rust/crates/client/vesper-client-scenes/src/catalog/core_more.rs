//! The rest of the core scenes: builds and installs, the terminal, git and GitHub, and the web.

use super::*;

pub(super) fn definitions() -> Vec<ScSceneDefinition> {
    vec![
        build(),
        install(),
        terminal(),
        github(),
        commit(),
        push(),
        pull_request(),
        repo_history(),
        web(),
        web_page(),
        video(),
    ]
}

fn build() -> ScSceneDefinition {
    let row = |name: &str, start: Option<f64>, settle: f64| {
        let mut keys = vec![kf(0.0).ty(-14.0).opacity(0.0)];
        if let Some(start) = start {
            keys.push(kf(start).ty(-14.0).opacity(0.0));
        }
        keys.extend([
            kf(settle).id().opacity(1.0),
            kf(0.85).id().opacity(1.0),
            kf(1.0).id().opacity(0.0),
        ]);
        anim(name, 4.0, E::EaseOut, keys).both()
    };
    let bricks = |xs: &[f64], y: f64| -> Vec<ScNode> {
        xs.iter()
            .map(|&x| rect(x, y, 16.0, 11.0, 2.5, ScStyle::paper()))
            .collect()
    };
    scene(
        "build",
        vec![
            path("M32 52H100", ScStyle::line()),
            anim_group(
                row("scene-row-1", None, 0.12),
                bricks(&[40.0, 58.0, 76.0], 39.0),
            ),
            anim_group(
                row("scene-row-2", Some(0.25), 0.37),
                bricks(&[49.0, 67.0], 26.0),
            ),
            anim_group(
                row("scene-row-3", Some(0.5), 0.62),
                vec![rect(58.0, 13.0, 16.0, 11.0, 2.5, ScStyle::accent())],
            ),
            center_group(
                anim(
                    "scene-bld-ok",
                    4.0,
                    E::EaseOut,
                    vec![
                        kf(0.0).scale(0.0),
                        kf(0.6).scale(0.0),
                        kf(0.67).scale(1.25),
                        kf(0.72).scale(1.0).opacity(1.0),
                        kf(0.86).scale(1.0).opacity(1.0),
                        kf(1.0).scale(0.0).opacity(0.0),
                    ],
                )
                .both(),
                done_badge(88.0, 16.0),
            ),
        ],
    )
}

fn install() -> ScSceneDefinition {
    let mut nodes: Vec<ScNode> = [(52.0, 0.0), (62.0, 0.8), (72.0, 1.6)]
        .iter()
        .map(|&(x, wait)| {
            rect(
                x,
                6.0,
                9.0,
                9.0,
                1.5,
                ScStyle::accent().with_animation(
                    anim(
                        "scene-drop",
                        2.4,
                        E::EaseIn,
                        vec![
                            kf(0.0).ty(-8.0).opacity(0.0),
                            kf(0.15).opacity(1.0),
                            kf(0.55).opacity(1.0),
                            kf(0.65).ty(22.0).opacity(0.0),
                            kf(1.0).ty(22.0).opacity(0.0),
                        ],
                    )
                    .delayed(wait)
                    .both(),
                ),
            )
        })
        .collect();
    nodes.push(anim_group(
        anim(
            "scene-bump",
            0.8,
            E::EaseOut,
            vec![
                kf(0.0).id(),
                kf(0.6).id(),
                kf(0.68).ty(2.0),
                kf(0.8).id(),
                kf(1.0).id(),
            ],
        ),
        vec![
            rect(46.0, 30.0, 40.0, 22.0, 2.0, ScStyle::paper()),
            path("M46 30L38 24 M86 30L94 24 M60 41H72", ScStyle::line()),
        ],
    ));
    scene("install", nodes)
}

fn terminal() -> ScSceneDefinition {
    scene(
        "terminal",
        vec![
            rect(28.0, 4.0, 76.0, 48.0, 4.0, ScStyle::paper()),
            viewport(
                36.0,
                8.0,
                60.0,
                30.0,
                vec![path(
                    "M0 5H42 M0 15H54 M0 25H30 M0 35H42 M0 45H54 M0 55H30",
                    ScStyle::line().with_animation(anim(
                        "scene-scroll-3",
                        3.0,
                        E::Steps { count: 3 },
                        vec![kf(1.0).ty(-30.0)],
                    )),
                )],
            ),
            path("M36 40l3 3-3 3", ScStyle::line_accent()),
            rect(
                44.0,
                39.0,
                5.0,
                8.0,
                0.0,
                ScStyle::accent().with_animation(scene_caret()),
            ),
        ],
    )
}

fn github() -> ScSceneDefinition {
    scene(
        "github",
        vec![
            path("M8 44H124", ScStyle::line()),
            path(
                "M24 44C40 44 40 14 56 14H88C104 14 104 44 120 44",
                ScStyle::line_done(),
            ),
            circle(24.0, 44.0, 3.5, ScStyle::muted()),
            circle(56.0, 14.0, 3.5, ScStyle::done()),
            circle(
                120.0,
                44.0,
                4.0,
                ScStyle::fill(C::Surface).with_stroke(C::Accent, 1.5),
            ),
            anim_group(
                anim(
                    "scene-commit",
                    3.2,
                    E::Linear,
                    vec![
                        kf(0.0).tx(-48.0).ty(30.0).opacity(0.0),
                        kf(0.04).opacity(1.0),
                        kf(0.08).tx(-38.5).ty(25.3),
                        kf(0.14).tx(-32.0).ty(15.0),
                        kf(0.20).tx(-25.5).ty(4.7),
                        kf(0.28).tx(-16.0).ty(0.0),
                        kf(0.64).tx(16.0).ty(0.0),
                        kf(0.72).tx(25.5).ty(4.7),
                        kf(0.78).tx(32.0).ty(15.0),
                        kf(0.84).tx(38.5).ty(25.3),
                        kf(0.92).tx(48.0).ty(30.0).opacity(1.0),
                        kf(1.0).tx(48.0).ty(30.0).opacity(0.0),
                    ],
                ),
                vec![
                    circle(72.0, 14.0, 7.0, ScStyle::done().with_opacity(0.25)),
                    circle(72.0, 14.0, 3.0, ScStyle::done()),
                ],
            ),
        ],
    )
}

fn commit() -> ScSceneDefinition {
    let mut nodes = vec![
        path("M12 40H120", ScStyle::line()),
        circle(28.0, 40.0, 3.5, ScStyle::muted()),
        circle(64.0, 40.0, 3.5, ScStyle::muted()),
    ];
    for (x, wait) in [(12.0, 0.0), (0.0, 0.15), (-12.0, 0.3)] {
        nodes.push(rect(
            96.0 - x,
            8.0,
            8.0,
            10.0,
            1.5,
            ScStyle::paper().center().with_animation(
                anim(
                    "scene-chip",
                    3.2,
                    E::EaseInOut,
                    vec![
                        kf(0.0).ty(-4.0).opacity(0.0),
                        kf(0.12).id().opacity(1.0),
                        kf(0.35).id().opacity(1.0),
                        kf(0.65).tx(x).ty(27.0).scale(0.3).opacity(0.0),
                        kf(1.0).tx(x).ty(27.0).scale(0.3).opacity(0.0),
                    ],
                )
                .delayed(wait)
                .both(),
            ),
        ));
    }
    nodes.push(circle(
        100.0,
        40.0,
        5.0,
        ScStyle::done().center().with_animation(
            anim(
                "scene-stamp",
                3.2,
                E::EaseOut,
                vec![
                    kf(0.0).scale(0.0),
                    kf(0.68).scale(0.0),
                    kf(0.78).scale(1.5),
                    kf(0.86).scale(1.0),
                    kf(1.0).scale(1.0),
                ],
            )
            .both(),
        ),
    ));
    scene("commit", nodes)
}

fn push() -> ScSceneDefinition {
    scene(
        "push",
        vec![
            path("M20 44L88 22", ScStyle::line()),
            circle(20.0, 44.0, 4.0, ScStyle::muted()),
            path(
                "M92 28a8 8 0 0 1 0-16 11 11 0 0 1 21-2 9 9 0 0 1 3 18z",
                ScStyle::line_accent().center().with_animation(anim(
                    "scene-arrive",
                    2.4,
                    E::EaseOut,
                    vec![
                        kf(0.0).id(),
                        kf(0.68).id(),
                        kf(0.8).scale(1.1),
                        kf(1.0).id(),
                    ],
                )),
            ),
            anim_group(
                anim(
                    "scene-push",
                    2.4,
                    E::EaseIn,
                    vec![
                        kf(0.0).tx(-68.0).ty(22.0).opacity(0.0),
                        kf(0.08).opacity(1.0),
                        kf(0.7).id().opacity(1.0),
                        kf(0.78).tx(3.0).ty(-1.0).opacity(0.0),
                        kf(1.0).tx(3.0).ty(-1.0).opacity(0.0),
                    ],
                )
                .both(),
                vec![
                    circle(88.0, 22.0, 7.0, ScStyle::done().with_opacity(0.25)),
                    circle(88.0, 22.0, 3.0, ScStyle::done()),
                ],
            ),
        ],
    )
}

fn pull_request() -> ScSceneDefinition {
    scene(
        "pull-request",
        vec![
            path("M10 44H122", ScStyle::line()),
            path(
                "M22 44C36 44 36 14 52 14H70C86 14 86 44 100 44",
                ScStyle::line_done()
                    .with_path_length_one()
                    .with_animation(scene_link()),
            ),
            circle(22.0, 44.0, 3.5, ScStyle::muted()),
            center_group(
                anim(
                    "scene-pop",
                    4.0,
                    E::EaseOut,
                    vec![
                        kf(0.0).scale(0.0),
                        kf(0.25).scale(0.0),
                        kf(0.35).scale(1.25),
                        kf(0.42).scale(1.0).opacity(1.0),
                        kf(0.85).scale(1.0).opacity(1.0),
                        kf(1.0).scale(1.0).opacity(0.0),
                    ],
                )
                .both(),
                vec![
                    circle(100.0, 44.0, 8.0, ScStyle::done()),
                    path("M96.5 44l2.5 2.5 4.5-5", check_stroke(2.0)),
                ],
            ),
        ],
    )
}

fn repo_history() -> ScSceneDefinition {
    let mut nodes = vec![path("M30 6V50", ScStyle::line())];
    nodes.extend(
        [10.0, 22.0, 34.0, 46.0]
            .iter()
            .map(|&cy| circle(30.0, cy, 3.0, ScStyle::muted())),
    );
    nodes.extend([
        path("M42 10H104 M42 22H88 M42 34H110 M42 46H78", ScStyle::line()),
        rect(
            22.0,
            4.0,
            94.0,
            12.0,
            2.0,
            ScStyle::accent().with_opacity(0.25).with_animation(
                anim(
                    "scene-log",
                    4.0,
                    E::EaseInOut,
                    vec![
                        kf(0.0).ty(36.0).opacity(0.0),
                        kf(0.05).ty(36.0).opacity(0.25),
                        kf(0.18).ty(36.0).opacity(0.25),
                        kf(0.25).ty(24.0),
                        kf(0.43).ty(24.0),
                        kf(0.5).ty(12.0),
                        kf(0.68).ty(12.0),
                        kf(0.75).id().opacity(0.25),
                        kf(0.93).id().opacity(0.25),
                        kf(1.0).id().opacity(0.0),
                    ],
                )
                .both(),
            ),
        ),
    ]);
    scene("repo-history", nodes)
}

fn web() -> ScSceneDefinition {
    let globe = || ScStyle::stroke(C::TextTertiary, 1.5);
    scene(
        "web",
        vec![
            circle(66.0, 28.0, 16.0, globe()),
            ellipse(66.0, 28.0, 7.0, 16.0, globe()),
            path("M50 28H82 M53 19H79 M53 37H79", globe()),
            group(
                ScStyle::none()
                    .with_origin(ScTransformOrigin::Point { x: 66.0, y: 28.0 })
                    .with_animation(scene_spin()),
                vec![group(
                    ScStyle::none()
                        .with_origin(ScTransformOrigin::Point { x: 79.0, y: 19.0 })
                        .with_animation(scene_spin().direction(ScDirection::Reverse)),
                    vec![
                        circle(
                            79.0,
                            19.0,
                            6.5,
                            ScStyle::fill(C::Surface).with_stroke(C::Accent, 2.0),
                        ),
                        path("M83.6 23.6l5.4 5.4", ScStyle::line_accent()),
                    ],
                )],
            ),
        ],
    )
}

fn web_page() -> ScSceneDefinition {
    let mut nodes = vec![
        rect(22.0, 4.0, 88.0, 48.0, 4.0, ScStyle::paper()),
        path(
            "M22 14H110",
            ScStyle::line().with_stroke_width(1.0).with_opacity(0.45),
        ),
    ];
    nodes.extend(
        [28.0, 33.0, 38.0]
            .iter()
            .map(|&cx| circle(cx, 9.0, 1.4, ScStyle::muted())),
    );
    nodes.extend([
        rect(
            45.0,
            6.8,
            44.0,
            4.4,
            2.0,
            ScStyle::empty().with_stroke_width(1.0).with_opacity(0.6),
        ),
        viewport(
            28.0,
            17.0,
            76.0,
            31.0,
            vec![anim_group(
                anim("scene-wp-scroll", 4.2, E::Linear, vec![kf(1.0).ty(-34.0)]),
                vec![
                    rect(
                        0.0,
                        2.0,
                        26.0,
                        13.0,
                        2.0,
                        ScStyle::accent().with_opacity(0.24),
                    ),
                    path("M32 5H68", ScStyle::line_accent().with_stroke_width(1.6)),
                    path(
                        "M32 11H62 M0 21H70 M0 28H54",
                        ScStyle::line().with_stroke_width(1.5),
                    ),
                    rect(
                        0.0,
                        36.0,
                        26.0,
                        13.0,
                        2.0,
                        ScStyle::accent().with_opacity(0.24),
                    ),
                    path("M32 39H68", ScStyle::line_accent().with_stroke_width(1.6)),
                    path(
                        "M32 45H62 M0 55H70 M0 62H54",
                        ScStyle::line().with_stroke_width(1.5),
                    ),
                ],
            )],
        ),
        rect(
            26.0,
            24.0,
            80.0,
            7.0,
            1.5,
            ScStyle::accent().with_opacity(0.18).with_animation(
                anim(
                    "scene-wp-scan",
                    2.4,
                    E::EaseInOut,
                    vec![kf(0.0).ty(-4.0), kf(1.0).ty(14.0)],
                )
                .alternate(),
            ),
        ),
    ]);
    scene("web-page", nodes)
}

fn video() -> ScSceneDefinition {
    scene(
        "video",
        vec![
            rect(40.0, 3.0, 52.0, 31.0, 4.0, ScStyle::paper()),
            path(
                "M61 11v15l12-7.5z",
                ScStyle::accent().center().with_animation(scene_node()),
            ),
            viewport(
                34.0,
                38.0,
                64.0,
                16.0,
                vec![path(
                    "M6 4H58 M14 12H50 M6 20H58 M14 28H50",
                    ScStyle::line().with_animation(anim(
                        "scene-scroll-2",
                        3.0,
                        E::Steps { count: 2 },
                        vec![kf(1.0).ty(-16.0)],
                    )),
                )],
            ),
        ],
    )
}
