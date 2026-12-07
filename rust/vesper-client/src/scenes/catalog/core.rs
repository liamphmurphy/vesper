//! The core scenes: thinking, planning, the wiki and tickets, code, builds, git and the web.

use super::*;

pub(super) fn definitions() -> Vec<ScSceneDefinition> {
    vec![
        thinking(),
        next_step(),
        wiki(),
        tickets(),
        ticket_lookup(),
        reading_code(),
        searching_code(),
        writing_code(),
        tests(),
    ]
}

fn thinking() -> ScSceneDefinition {
    let drift = |name: &str, duration: f64, tx: f64, ty: f64| {
        anim(name, duration, E::EaseInOut, vec![kf(0.5).tx(tx).ty(ty)])
    };
    scene(
        "thinking",
        vec![
            circle(
                66.0,
                28.0,
                21.0,
                ScStyle::stroke(C::Accent, 1.5)
                    .with_stroke_opacity(0.3)
                    .center()
                    .with_animation(anim(
                        "scene-breathe",
                        3.2,
                        E::EaseInOut,
                        vec![kf(0.5).scale(1.12).opacity(0.55)],
                    )),
            ),
            circle(
                66.0,
                28.0,
                12.5,
                ScStyle::stroke(C::BorderStrong, 1.2)
                    .with_dash(&[3.0, 3.0])
                    .with_opacity(0.7),
            ),
            path(
                "M52 31L66 19L80 31Z",
                ScStyle::line_accent()
                    .with_stroke_width(1.2)
                    .with_opacity(0.35),
            ),
            circle(
                52.0,
                31.0,
                3.6,
                ScStyle::accent().with_opacity(0.65).with_animation(drift(
                    "scene-drift-a",
                    3.6,
                    5.0,
                    -5.0,
                )),
            ),
            circle(
                66.0,
                19.0,
                4.6,
                ScStyle::accent().with_animation(drift("scene-drift-b", 4.2, -6.0, 5.0)),
            ),
            circle(
                80.0,
                31.0,
                3.4,
                ScStyle::warm().with_opacity(0.85).with_animation(drift(
                    "scene-drift-c",
                    3.0,
                    4.0,
                    6.0,
                )),
            ),
        ],
    )
}

fn next_step() -> ScSceneDefinition {
    let branches = [
        "M30 28C52 28 62 12 92 12",
        "M30 28H96",
        "M30 28C52 28 62 44 92 44",
    ];
    let mut nodes: Vec<ScNode> = branches
        .iter()
        .map(|d| path(*d, ScStyle::empty().with_dash(&[3.0, 3.0])))
        .collect();
    nodes.extend([
        circle(98.0, 12.0, 5.0, ScStyle::empty()),
        circle(102.0, 28.0, 5.0, ScStyle::empty()),
        circle(98.0, 44.0, 5.0, ScStyle::empty()),
        path(
            branches[0],
            ScStyle::line_accent()
                .with_path_length_one()
                .with_base_dash_offset(1.0)
                .with_animation(anim(
                    "scene-ns-probe-a",
                    4.8,
                    E::EaseInOut,
                    vec![
                        kf(0.0).dash(1.0),
                        kf(0.09).dash(0.5),
                        kf(0.18).dash(1.0),
                        kf(1.0).dash(1.0),
                    ],
                )),
        ),
        path(
            branches[2],
            ScStyle::line_accent()
                .with_path_length_one()
                .with_base_dash_offset(1.0)
                .with_animation(anim(
                    "scene-ns-probe-b",
                    4.8,
                    E::EaseInOut,
                    vec![
                        kf(0.0).dash(1.0),
                        kf(0.16).dash(1.0),
                        kf(0.25).dash(0.5),
                        kf(0.34).dash(1.0),
                        kf(1.0).dash(1.0),
                    ],
                )),
        ),
        path(
            branches[1],
            ScStyle::line_accent()
                .with_path_length_one()
                .with_animation(anim(
                    "scene-ns-commit",
                    4.8,
                    E::EaseInOut,
                    vec![
                        kf(0.0).opacity(1.0).dash(1.0),
                        kf(0.32).opacity(1.0).dash(1.0),
                        kf(0.5).opacity(1.0).dash(0.0),
                        kf(0.84).opacity(1.0).dash(0.0),
                        kf(0.96).opacity(0.0).dash(0.0),
                        kf(1.0).opacity(0.0).dash(0.0),
                    ],
                )),
        ),
        circle(
            102.0,
            28.0,
            5.0,
            ScStyle::accent().center().with_animation(anim(
                "scene-ns-chosen",
                4.8,
                E::EaseOut,
                vec![
                    kf(0.0).scale(0.0).opacity(1.0),
                    kf(0.48).scale(0.0).opacity(1.0),
                    kf(0.55).scale(1.2),
                    kf(0.6).scale(1.0).opacity(1.0),
                    kf(0.84).scale(1.0).opacity(1.0),
                    kf(0.96).scale(1.0).opacity(0.0),
                    kf(1.0).scale(1.0).opacity(0.0),
                ],
            )),
        ),
        anim_group(
            anim(
                "scene-ns-from",
                4.8,
                E::EaseInOut,
                vec![
                    kf(0.0).opacity(1.0),
                    kf(0.3).opacity(1.0),
                    kf(0.4).opacity(0.6),
                    kf(0.5).opacity(1.0),
                    kf(1.0).opacity(1.0),
                ],
            ),
            done_badge(22.0, 28.0),
        ),
    ]);
    scene("next-step", nodes)
}

fn wiki() -> ScSceneDefinition {
    scene(
        "wiki",
        vec![
            rect(20.0, 6.0, 46.0, 44.0, 3.0, ScStyle::paper()),
            rect(66.0, 6.0, 46.0, 44.0, 3.0, ScStyle::paper()),
            rect(
                26.0,
                13.0,
                20.0,
                7.0,
                2.0,
                ScStyle::accent().with_opacity(0.28),
            ),
            path(
                "M26 26H58 M26 33H52 M26 40H56",
                ScStyle::line().with_stroke_width(1.5),
            ),
            rect(
                70.0,
                19.0,
                38.0,
                8.0,
                1.5,
                ScStyle::accent().with_opacity(0.28).with_animation(
                    anim(
                        "scene-sweep",
                        2.4,
                        E::EaseInOut,
                        vec![kf(0.0).ty(-6.0), kf(1.0).ty(18.0)],
                    )
                    .alternate(),
                ),
            ),
            path("M73 14H96", ScStyle::line_accent().with_stroke_width(1.6)),
            path(
                "M73 23H105 M73 31H101 M73 39H94",
                ScStyle::line().with_stroke_width(1.5),
            ),
        ],
    )
}

fn tickets() -> ScSceneDefinition {
    let mut nodes: Vec<ScNode> = [24.0, 58.0, 92.0]
        .iter()
        .map(|&x| rect(x, 5.0, 26.0, 46.0, 3.0, ScStyle::empty()))
        .collect();
    nodes.extend([
        rect(27.0, 36.0, 20.0, 10.0, 2.0, ScStyle::paper()),
        rect(61.0, 36.0, 20.0, 10.0, 2.0, ScStyle::paper()),
        rect(95.0, 26.0, 20.0, 10.0, 2.0, ScStyle::paper()),
        rect(
            27.0,
            12.0,
            20.0,
            10.0,
            2.0,
            ScStyle::accent().with_animation(
                anim(
                    "scene-card",
                    3.6,
                    E::EaseInOut,
                    vec![
                        kf(0.0).id().opacity(0.0),
                        kf(0.06).id().opacity(1.0),
                        kf(0.15).id().opacity(1.0),
                        kf(0.35).tx(34.0),
                        kf(0.55).tx(34.0),
                        kf(0.75).tx(68.0).opacity(1.0),
                        kf(0.9).tx(68.0).opacity(1.0),
                        kf(1.0).tx(68.0).opacity(0.0),
                    ],
                )
                .both(),
            ),
        ),
    ]);
    scene("tickets", nodes)
}

fn ticket_lookup() -> ScSceneDefinition {
    let mut nodes = vec![
        path(
            "M120 28H40",
            ScStyle::line_accent()
                .with_stroke_opacity(0.35)
                .with_path_length_one()
                .with_animation(scene_link()),
        ),
        circle(
            22.0,
            28.0,
            10.0,
            ScStyle::fill(C::Accent)
                .with_fill_opacity(0.18)
                .with_stroke(C::Accent, 1.5)
                .center()
                .with_animation(scene_node().delayed(0.7)),
        ),
        circle(22.0, 28.0, 3.5, ScStyle::accent()),
    ];
    for (y, epic, wait) in [(7.0, false, 0.0), (22.0, false, 0.55), (37.0, true, 1.1)] {
        let pull = anim(
            "scene-pull",
            3.6,
            MOTION_EASE,
            vec![
                kf(0.0).tx(64.0).opacity(0.0),
                kf(0.1).opacity(1.0),
                kf(0.32).id().opacity(1.0),
                kf(0.86).id().opacity(1.0),
                kf(1.0).id().opacity(0.0),
            ],
        )
        .delayed(wait)
        .both();
        let badge = if epic {
            path(
                format!("M47 {}l2.5-2.5 2.5 2.5-2.5 2.5z", fmt(y + 6.0)),
                ScStyle::fill(C::SurfaceRaised),
            )
        } else {
            path(
                format!("M47 {}H52", fmt(y + 6.0)),
                ScStyle::line().with_stroke(C::Accent, 1.5),
            )
        };
        let title_line = path(
            format!("M56 {}H{}", fmt(y + 6.0), if epic { 70 } else { 72 }),
            if epic {
                ScStyle::line().with_stroke(C::SurfaceRaised, 1.5)
            } else {
                ScStyle::line().with_stroke_width(1.5)
            },
        );
        let card = if epic {
            ScStyle::accent()
        } else {
            ScStyle::paper()
        };
        nodes.push(anim_group(
            pull,
            vec![
                rect(
                    42.0,
                    y,
                    34.0,
                    12.0,
                    2.5,
                    card.with_opacity(if epic { 0.85 } else { 1.0 }),
                ),
                badge,
                title_line,
            ],
        ));
    }
    scene("ticket-lookup", nodes)
}

fn reading_code() -> ScSceneDefinition {
    scene(
        "reading-code",
        vec![
            rect(18.0, 4.0, 96.0, 48.0, 4.0, ScStyle::paper()),
            path(
                "M30 8V48",
                ScStyle::line().with_stroke_width(1.0).with_opacity(0.35),
            ),
            path(
                "M23 13H26 M23 22H26 M23 31H26 M23 40H26",
                ScStyle::line().with_stroke_width(1.4).with_opacity(0.45),
            ),
            path("M35 13H68", ScStyle::line_accent().with_stroke_width(1.8)),
            path(
                "M41 22H104 M41 31H86 M35 40H96",
                ScStyle::line().with_stroke_width(1.7),
            ),
            rect(
                33.0,
                22.0,
                75.0,
                9.0,
                2.0,
                ScStyle::accent().with_opacity(0.25).with_animation(anim(
                    "scene-scan",
                    2.2,
                    E::Linear,
                    vec![
                        kf(0.0).ty(-13.0).opacity(0.0),
                        kf(0.12).opacity(0.25),
                        kf(0.88).opacity(0.25),
                        kf(1.0).ty(17.0).opacity(0.0),
                    ],
                )),
            ),
        ],
    )
}

fn searching_code() -> ScSceneDefinition {
    scene(
        "searching-code",
        vec![
            rect(18.0, 4.0, 96.0, 48.0, 4.0, ScStyle::paper()),
            path(
                "M28 14H66 M34 24H98 M34 34H84 M28 44H74",
                ScStyle::line().with_stroke_width(1.6),
            ),
            rect(
                48.0,
                19.5,
                32.0,
                9.0,
                2.0,
                ScStyle::accent()
                    .with_opacity(0.32)
                    .center()
                    .with_animation(story(
                        "scene-sc-hit",
                        vec![
                            kf(0.0).sx(0.4).opacity(0.0),
                            kf(0.4).sx(0.4).opacity(0.0),
                            kf(0.48).id().opacity(0.32),
                            kf(0.88).id().opacity(0.32),
                            kf(1.0).opacity(0.0),
                        ],
                    )),
            ),
            path(
                "M52 24H76",
                ScStyle::line_accent()
                    .with_stroke_width(1.8)
                    .center()
                    .with_animation(story(
                        "scene-sc-match",
                        vec![
                            kf(0.0).opacity(0.0),
                            kf(0.4).opacity(0.0),
                            kf(0.48).opacity(1.0),
                            kf(0.88).opacity(1.0),
                            kf(1.0).opacity(0.0),
                        ],
                    )),
            ),
            center_group(
                story_e(
                    "scene-sc-lens",
                    E::EaseInOut,
                    vec![
                        kf(0.0).tx(-24.0).ty(-10.0),
                        kf(0.1).tx(-24.0).ty(-10.0),
                        kf(0.26).tx(18.0).ty(10.0),
                        kf(0.44).id(),
                        kf(0.84).id(),
                        kf(1.0).tx(-24.0).ty(-10.0),
                    ],
                ),
                vec![
                    circle(
                        64.0,
                        24.0,
                        8.5,
                        ScStyle::fill(C::Surface)
                            .with_fill_opacity(0.35)
                            .with_stroke(C::Accent, 2.0),
                    ),
                    path("M70 30l6 6", ScStyle::line_accent()),
                ],
            ),
        ],
    )
}

/// `writing-code`, which `writing-reply` aliases.
fn writing_code() -> ScSceneDefinition {
    let type_line = |d: &str, style: ScStyle, name: &str, from: f64, to: f64| {
        let mut keys = vec![kf(0.0).sx(0.0)];
        if from > 0.0 {
            keys.push(kf(from).sx(0.0));
        }
        keys.extend([kf(to).sx(1.0), kf(1.0).sx(1.0)]);
        path(
            d,
            style
                .with_stroke_width(1.8)
                .left_center()
                .with_animation(anim(name, 4.0, E::Linear, keys)),
        )
    };
    let mut nodes = vec![
        rect(18.0, 4.0, 96.0, 48.0, 4.0, ScStyle::paper()),
        path(
            "M18 13H114",
            ScStyle::line().with_stroke_width(1.0).with_opacity(0.45),
        ),
    ];
    nodes.extend(
        [24.0, 29.0, 34.0]
            .iter()
            .map(|&cx| circle(cx, 8.5, 1.3, ScStyle::muted())),
    );
    nodes.extend([
        type_line(
            "M26 20H78",
            ScStyle::line_accent(),
            "scene-type-1",
            0.0,
            0.2,
        ),
        type_line("M34 28H102", ScStyle::line(), "scene-type-2", 0.2, 0.4),
        type_line("M34 36H84", ScStyle::line_done(), "scene-type-3", 0.4, 0.6),
        type_line("M34 44H66", ScStyle::line_done(), "scene-type-4", 0.6, 0.75),
        anim_group(
            anim(
                "scene-caret-path",
                4.0,
                E::Linear,
                vec![
                    kf(0.0).tx(-42.0).ty(-24.0),
                    kf(0.2).tx(10.0).ty(-24.0),
                    kf(0.2001).tx(-34.0).ty(-16.0),
                    kf(0.4).tx(34.0).ty(-16.0),
                    kf(0.4001).tx(-34.0).ty(-8.0),
                    kf(0.6).tx(16.0).ty(-8.0),
                    kf(0.6001).tx(-34.0).ty(0.0),
                    kf(0.75).tx(0.0).ty(0.0),
                    kf(1.0).tx(0.0).ty(0.0),
                ],
            ),
            vec![rect(
                68.0,
                40.5,
                1.8,
                7.0,
                0.5,
                ScStyle::fill(C::Text).with_animation(scene_caret()),
            )],
        ),
    ]);
    scene("writing-code", nodes)
}

fn tests() -> ScSceneDefinition {
    let mut nodes = vec![rect(20.0, 4.0, 92.0, 48.0, 4.0, ScStyle::paper())];
    for (y, end, i) in [(14.0, 88.0, 0), (26.0, 98.0, 1), (38.0, 82.0, 2)] {
        let start = 0.06 + f64::from(i) * 0.2;
        let peak = 0.12 + f64::from(i) * 0.2;
        let settle = 0.16 + f64::from(i) * 0.2;
        let pop = story(
            &format!("scene-ts-{i}"),
            vec![
                kf(0.0).scale(0.0),
                kf(start).scale(0.0),
                kf(peak).scale(1.25),
                kf(settle).scale(1.0),
                kf(0.88).scale(1.0),
                kf(1.0).scale(0.0),
            ],
        );
        nodes.extend([
            circle(31.0, y, 4.5, ScStyle::empty().with_stroke_width(1.3)),
            center_group(
                pop,
                vec![
                    circle(31.0, y, 4.5, ScStyle::done()),
                    path(format!("M29 {}l1.4 1.4 2.7-2.8", fmt(y)), check_stroke(1.4)),
                ],
            ),
            path(
                format!("M41 {}H{}", fmt(y), fmt(end)),
                ScStyle::line().with_stroke_width(1.6),
            ),
        ]);
    }
    nodes.extend([
        path(
            "M28 46.5H104",
            ScStyle::line().with_stroke_width(2.0).with_opacity(0.25),
        ),
        path(
            "M28 46.5H104",
            ScStyle::line_done()
                .with_stroke_width(2.0)
                .left_center()
                .with_animation(story_e(
                    "scene-ts-bar",
                    E::Linear,
                    vec![
                        kf(0.0).sx(0.0),
                        kf(0.06).sx(0.0),
                        kf(0.56).sx(1.0).opacity(1.0),
                        kf(0.88).sx(1.0).opacity(1.0),
                        kf(1.0).sx(1.0).opacity(0.0),
                    ],
                )),
        ),
    ]);
    scene("tests", nodes)
}
