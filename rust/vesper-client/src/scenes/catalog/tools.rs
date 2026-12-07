//! The first half of the tools scenes: personas, schedules, learning, research, spaces, saved
//! links, projects and the library (`tools_more.rs` has the rest).

use super::creation::pop_keys;
use super::creation_more::lens;
use super::*;

pub(super) fn definitions() -> Vec<ScSceneDefinition> {
    vec![
        persona(),
        schedule(),
        learning(),
        research(),
        space(),
        saved_links(),
        projects(),
        library(),
    ]
}

/// A path that draws itself from `start` to `end`, then fades.
pub(super) fn draw_keys(start: f64, end: f64) -> Vec<Kf> {
    vec![
        kf(0.0).opacity(1.0).dash(1.0),
        kf(start).opacity(1.0).dash(1.0),
        kf(end).opacity(1.0).dash(0.0),
        kf(0.88).opacity(1.0).dash(0.0),
        kf(1.0).opacity(0.0).dash(0.0),
    ]
}

/// Children that pop in at `start`, overshooting to `peak`, holding until `hold`.
pub(super) fn pop_at(start: f64, peak: f64, hold: f64) -> Vec<Kf> {
    vec![
        kf(0.0).scale(0.0),
        kf(start).scale(0.0),
        kf(start + 0.05).scale(peak),
        kf(start + 0.08).scale(1.0),
        kf(hold).scale(1.0),
        kf(1.0).scale(0.0),
    ]
}

/// Children that drop or slide in from (`dx`, `dy`) between `start` and `end`.
pub(super) fn arrive_keys(dx: f64, dy: f64, start: Option<f64>, end: f64, hold: f64) -> Vec<Kf> {
    let mut keys = vec![kf(0.0).tx(dx).ty(dy).opacity(0.0)];
    if let Some(start) = start {
        keys.push(kf(start).tx(dx).ty(dy).opacity(0.0));
    }
    keys.extend([
        kf(end).id().opacity(1.0),
        kf(hold).id().opacity(1.0),
        kf(1.0).opacity(0.0),
    ]);
    keys
}

fn persona() -> ScSceneDefinition {
    let stroke = |d: &str, name: &str, start: f64, end: f64| {
        path(
            d,
            ScStyle::line_accent()
                .with_path_length_one()
                .center()
                .with_animation(story(name, draw_keys(start, end))),
        )
    };
    let sparkle = |x: f64, y: f64, s: f64, name: &str, (start, top, settle): (f64, f64, f64)| {
        path(
            sparkle_path(x, y, s),
            ScStyle::warm()
                .center()
                .with_animation(story(name, pop_keys(start, top, 1.3, settle, 0.88))),
        )
    };
    scene(
        "persona",
        vec![
            rect(44.0, 4.0, 44.0, 48.0, 6.0, ScStyle::paper()),
            stroke("M66 13a8 8 0 1 1-.01 0", "scene-pe-head", 0.02, 0.3),
            stroke(
                "M52 47c0-9 6-14 14-14s14 5 14 14",
                "scene-pe-body",
                0.26,
                0.56,
            ),
            sparkle(100.0, 14.0, 6.0, "scene-pe-s0", (0.58, 0.63, 0.66)),
            sparkle(32.0, 40.0, 4.5, "scene-pe-s1", (0.66, 0.71, 0.74)),
        ],
    )
}

fn schedule() -> ScSceneDefinition {
    let mut nodes = vec![
        circle(38.0, 28.0, 19.0, ScStyle::paper()),
        path(
            "M38 12v3 M38 41v3 M22 28h3 M51 28h3",
            ScStyle::line().with_stroke_width(1.5),
        ),
        path("M38 28l-6 4", ScStyle::line()),
        path(
            "M38 28V16",
            ScStyle::line_accent()
                .with_origin(ScTransformOrigin::Point { x: 38.0, y: 28.0 })
                .with_animation(scene_spin()),
        ),
        circle(38.0, 28.0, 2.0, ScStyle::accent()),
        rect(68.0, 8.0, 50.0, 42.0, 3.0, ScStyle::paper()),
        rect(68.0, 8.0, 50.0, 8.0, 3.0, ScStyle::accent()),
        rect(68.0, 12.0, 50.0, 4.0, 0.0, ScStyle::accent()),
    ];
    for y in [25.0, 34.0, 43.0] {
        for x in [77.0, 88.0, 99.0, 110.0] {
            nodes.push(circle(x, y, 2.4, ScStyle::muted().with_opacity(0.45)));
        }
    }
    for (i, y) in [25.0, 34.0, 43.0].into_iter().enumerate() {
        let s = 0.1 + i as f64 * 0.22;
        let p = 0.15 + i as f64 * 0.22;
        let e = 0.18 + i as f64 * 0.22;
        nodes.push(circle(
            88.0,
            y,
            3.4,
            ScStyle::accent().center().with_animation(story(
                &format!("scene-sch-d{i}"),
                vec![
                    kf(0.0).scale(0.0),
                    kf(s).scale(0.0),
                    kf(p).scale(1.3),
                    kf(e).scale(1.0),
                    kf(0.9).scale(1.0),
                    kf(1.0).scale(0.0),
                ],
            )),
        ));
    }
    scene("schedule", nodes)
}

fn learning() -> ScSceneDefinition {
    let trail = "M18 44C34 44 34 16 52 16S70 44 88 44S104 16 114 16";
    let mut nodes = vec![
        path(trail, ScStyle::line().with_opacity(0.35)),
        path(
            trail,
            ScStyle::line_done()
                .with_path_length_one()
                .center()
                .with_animation(story_e(
                    "scene-lm-path",
                    E::Linear,
                    vec![
                        kf(0.0).opacity(1.0).dash(1.0),
                        kf(0.02).opacity(1.0).dash(1.0),
                        kf(0.7).opacity(1.0).dash(0.0),
                        kf(0.9).opacity(1.0).dash(0.0),
                        kf(1.0).opacity(0.0).dash(0.0),
                    ],
                )),
        ),
    ];
    for (i, (x, y, s)) in [(18.0, 44.0, 0.02), (52.0, 16.0, 0.25), (88.0, 44.0, 0.48)]
        .into_iter()
        .enumerate()
    {
        nodes.push(center_group(
            story(&format!("scene-lm-n{i}"), pop_at(s, 1.3, 0.9)),
            done_badge(x, y),
        ));
    }
    nodes.push(group(
        ScStyle::none()
            .with_origin(ScTransformOrigin::LeftBottom)
            .with_animation(story(
                "scene-lm-n3",
                vec![
                    kf(0.0).scale(0.0),
                    kf(0.7).scale(0.0),
                    kf(0.75).scale(1.3),
                    kf(0.78).scale(1.0),
                    kf(0.9).scale(1.0),
                    kf(1.0).scale(0.0),
                ],
            )),
        vec![
            path("M114 24V5", ScStyle::line_accent().with_stroke_width(1.5)),
            path("M114 5.5h11l-3 3.5 3 3.5h-11z", ScStyle::warm()),
        ],
    ));
    scene("learning", nodes)
}

fn research() -> ScSceneDefinition {
    let mut nodes = vec![rect(18.0, 4.0, 62.0, 48.0, 3.0, ScStyle::paper())];
    for (i, d) in ["M26 14H70", "M26 23H64", "M26 32H72", "M26 41H54"]
        .into_iter()
        .enumerate()
    {
        let s = 0.02 + i as f64 * 0.2;
        let e = 0.18 + i as f64 * 0.2;
        let style = if i > 0 {
            ScStyle::line()
        } else {
            ScStyle::line_accent()
        };
        nodes.push(path(
            d,
            style.left_center().with_animation(story_e(
                &format!("scene-rt-{i}"),
                E::Linear,
                vec![
                    kf(0.0).sx(0.0),
                    kf(s).sx(0.0),
                    kf(e).id().opacity(1.0),
                    kf(0.88).id().opacity(1.0),
                    kf(1.0).opacity(0.0),
                ],
            )),
        ));
    }
    for y in [8.0, 23.0, 38.0] {
        nodes.push(plain_group(vec![
            rect(92.0, y, 28.0, 10.0, 2.0, ScStyle::paper()),
            path(
                format!("M97 {}H113", fmt(y + 5.0)),
                ScStyle::line().with_stroke_width(1.5),
            ),
        ]));
    }
    for (i, (x, y)) in [(73.0, 12.0), (67.0, 21.0), (75.0, 30.0)]
        .into_iter()
        .enumerate()
    {
        let ls = 0.18 + i as f64 * 0.2;
        let ss = 0.22 + i as f64 * 0.2;
        nodes.push(plain_group(vec![
            path(
                format!("M91 {}L{} {}", 13 + 15 * i, fmt(x + 3.0), fmt(y)),
                ScStyle::line_accent()
                    .with_stroke_width(1.2)
                    .with_stroke_opacity(0.6)
                    .with_path_length_one()
                    .center()
                    .with_animation(story(&format!("scene-rl-{i}"), draw_keys(ls, ls + 0.06))),
            ),
            circle(
                x,
                y,
                2.0,
                ScStyle::accent()
                    .center()
                    .with_animation(story(&format!("scene-rsup-{i}"), pop_at(ss, 1.3, 0.88))),
            ),
        ]));
    }
    scene("research", nodes)
}

fn space() -> ScSceneDefinition {
    let mut nodes = vec![
        path(
            "M30 12H102V50H30Z",
            ScStyle::line_accent()
                .round_join()
                .with_path_length_one()
                .center()
                .with_animation(story_e("scene-sp-o", E::EaseInOut, draw_keys(0.02, 0.3))),
        ),
        rect(
            30.0,
            4.0,
            26.0,
            8.0,
            2.0,
            ScStyle::accent()
                .with_origin(ScTransformOrigin::LeftBottom)
                .with_animation(story(
                    "scene-sp-tab",
                    vec![
                        kf(0.0).sx(0.0),
                        kf(0.3).sx(0.0),
                        kf(0.38).sx(1.0),
                        kf(0.88).sx(1.0),
                        kf(1.0).sx(1.0).opacity(0.0),
                    ],
                )),
        ),
    ];
    for (i, x) in [40.0, 59.0, 78.0].into_iter().enumerate() {
        let s = 0.38 + i as f64 * 0.08;
        let e = 0.46 + i as f64 * 0.08;
        nodes.push(center_group(
            story(
                &format!("scene-sp-i{i}"),
                arrive_keys(0.0, -14.0, Some(s), e, 0.88),
            ),
            vec![
                rect(x, 26.0, 14.0, 16.0, 2.0, ScStyle::paper()),
                path(
                    format!("M{} 31H{}", fmt(x + 4.0), fmt(x + 10.0)),
                    ScStyle::line().with_stroke_width(1.5),
                ),
            ],
        ));
    }
    scene("space", nodes)
}

fn saved_links() -> ScSceneDefinition {
    scene(
        "saved-links",
        vec![
            rect(52.0, 14.0, 50.0, 36.0, 3.0, ScStyle::paper()),
            rect(46.0, 10.0, 50.0, 36.0, 3.0, ScStyle::paper()),
            rect(40.0, 6.0, 50.0, 36.0, 3.0, ScStyle::paper()),
            rect(
                44.0,
                10.0,
                16.0,
                12.0,
                1.5,
                ScStyle::accent().with_opacity(0.3),
            ),
            path(
                "M64 13H76 M64 19H72",
                ScStyle::line().with_stroke_width(1.5),
            ),
            path(
                "M44 29H82 M44 35H70",
                ScStyle::line().with_stroke_width(1.5).with_opacity(0.6),
            ),
            path(
                "M78 6V20l4-3 4 3V6z",
                ScStyle::warm().center().with_animation(story(
                    "scene-sl-r",
                    arrive_keys(0.0, -12.0, Some(0.06), 0.24, 0.86),
                )),
            ),
        ],
    )
}

fn projects() -> ScSceneDefinition {
    let mut lifted = folder_nodes(51.0);
    lifted.extend([
        rect(
            53.0,
            15.0,
            12.0,
            7.0,
            1.5,
            ScStyle::accent().center().with_animation(story(
                "scene-pj-tab",
                vec![
                    kf(0.0).opacity(0.0),
                    kf(0.4).opacity(0.0),
                    kf(0.48).opacity(1.0),
                    kf(0.88).opacity(1.0),
                    kf(1.0).opacity(0.0),
                ],
            )),
        ),
        rect(
            51.0,
            19.0,
            30.0,
            25.0,
            2.5,
            ScStyle::paper().with_fill(None),
        ),
        center_group(
            story("scene-pj-check", pop_keys(0.54, 0.59, 1.3, 0.62, 0.88)),
            done_badge(81.0, 19.0),
        ),
    ]);
    scene(
        "projects",
        vec![
            center_group(
                story("scene-pj-f0", arrive_keys(0.0, -8.0, None, 0.1, 0.88)),
                folder_nodes(16.0),
            ),
            center_group(
                story(
                    "scene-pj-f1",
                    arrive_keys(0.0, -8.0, Some(0.08), 0.18, 0.88),
                ),
                vec![center_group(
                    story_e(
                        "scene-pj-lift",
                        E::EaseInOut,
                        vec![
                            kf(0.0).id(),
                            kf(0.36).id(),
                            kf(0.46).ty(-5.0),
                            kf(0.88).ty(-5.0),
                            kf(1.0).id(),
                        ],
                    ),
                    lifted,
                )],
            ),
            center_group(
                story(
                    "scene-pj-f2",
                    arrive_keys(0.0, -8.0, Some(0.16), 0.26, 0.88),
                ),
                folder_nodes(86.0),
            ),
        ],
    )
}

fn library() -> ScSceneDefinition {
    let mut nodes = shelf_tile(
        30.0,
        6.0,
        vec![
            path(
                "M33 22l5-6 4 4 3-3 4 5z",
                ScStyle::accent().with_opacity(0.55),
            ),
            circle(46.0, 11.0, 2.0, ScStyle::warm()),
        ],
    );
    nodes.extend(shelf_tile(
        56.0,
        6.0,
        vec![path(
            "M60 11H74 M60 15.5H72 M60 20H68",
            ScStyle::line().with_stroke_width(1.5),
        )],
    ));
    nodes.extend(shelf_tile(
        82.0,
        6.0,
        vec![path(
            "M86 22v-5h3v5z M91 22v-9h3v9z M96 22v-7h3v7z",
            ScStyle::accent().with_opacity(0.8),
        )],
    ));
    nodes.extend(shelf_tile(
        30.0,
        31.0,
        vec![
            rect(33.0, 35.0, 7.0, 5.0, 1.0, ScStyle::empty()),
            rect(44.0, 42.0, 7.0, 5.0, 1.0, ScStyle::empty()),
            path(
                "M40 37.5C44 37.5 44 44.5 44 44.5",
                ScStyle::line().with_stroke_width(1.2),
            ),
        ],
    ));
    let mut picked = shelf_tile(
        56.0,
        31.0,
        vec![path("M64 35.5v10l8-5z", ScStyle::accent())],
    );
    picked.push(rect(
        56.0,
        31.0,
        22.0,
        19.0,
        2.0,
        ScStyle::accent()
            .with_opacity(0.3)
            .center()
            .with_animation(story(
                "scene-lib-hit",
                vec![
                    kf(0.0).opacity(0.0),
                    kf(0.46).opacity(0.0),
                    kf(0.52).opacity(0.3),
                    kf(0.88).opacity(0.3),
                    kf(1.0).opacity(0.0),
                ],
            )),
    ));
    nodes.push(center_group(
        story(
            "scene-lib-pop",
            vec![
                kf(0.0).id(),
                kf(0.5).id(),
                kf(0.56).scale(1.14),
                kf(0.62).scale(1.08),
                kf(0.88).scale(1.08),
                kf(1.0).id(),
            ],
        ),
        picked,
    ));
    nodes.extend(shelf_tile(
        82.0,
        31.0,
        vec![path(
            "M85 47l5-6 4 4 3-3 4 5z",
            ScStyle::muted().with_opacity(0.6),
        )],
    ));
    nodes.push(center_group(
        story_e(
            "scene-lib-lens",
            E::EaseInOut,
            vec![
                kf(0.0).id(),
                kf(0.08).id(),
                kf(0.2).tx(26.0),
                kf(0.32).tx(26.0),
                kf(0.46).tx(26.0).ty(25.0),
                kf(0.84).tx(26.0).ty(25.0),
                kf(1.0).id(),
            ],
        ),
        lens(41.0, 15.5, 6.5, "M45.6 20.1l4.4 4.4"),
    ));
    scene("library", nodes)
}
