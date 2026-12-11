//! The second half of the tools scenes: the inbox, charts and diagrams, apps, databases, HTTP,
//! PDFs, subagents, choices and Code Mode scripts.

use super::creation::{drawn_link, pop_keys};
use super::tools::{arrive_keys, draw_keys, pop_at};
use super::*;

pub(super) fn definitions() -> Vec<ScSceneDefinition> {
    vec![
        inbox(),
        chart(),
        diagram(),
        app(),
        custom_app(),
        database(),
        http(),
        pdf(),
        subagent(),
        choices(),
        script(),
    ]
}

/// The three traffic-light dots of a window's title bar.
fn title_dots(xs: [f64; 3], cy: f64, r: f64) -> Vec<ScNode> {
    xs.iter()
        .map(|&cx| circle(cx, cy, r, ScStyle::muted()))
        .collect()
}

fn inbox() -> ScSceneDefinition {
    let mut cards: [(ScColorToken, f64, f64); 3] = [
        (C::Accent, 5.0, 80.0),
        (C::StateDone, 23.0, 84.0),
        (C::StateProgress, 14.0, 74.0),
    ];
    cards.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut nodes = Vec::new();
    for (i, (dot, y, end)) in cards.into_iter().enumerate() {
        let s = i as f64 * 0.14;
        let e = 0.12 + i as f64 * 0.14;
        nodes.push(center_group(
            story(
                &format!("scene-ib-c{i}"),
                arrive_keys(0.0, -10.0, Some(s), e, 0.88),
            ),
            vec![
                rect(42.0, y, 48.0, 8.0, 2.0, ScStyle::paper()),
                circle(47.0, y + 4.0, 2.0, ScStyle::fill(dot)),
                path(
                    format!("M52 {}H{}", fmt(y + 4.0), fmt(end)),
                    ScStyle::line().with_stroke_width(1.5),
                ),
            ],
        ));
    }
    nodes.extend([
        path(
            "M28 34h20l4 6h28l4-6h20v16H28z",
            ScStyle::paper().round_join(),
        ),
        center_group(
            story("scene-ib-n", pop_keys(0.46, 0.51, 1.35, 0.54, 0.88)),
            vec![
                circle(108.0, 34.0, 6.5, ScStyle::warm()),
                text(108.0, 37.0, "3", 8.5, C::Surface),
            ],
        ),
    ]);
    scene("inbox", nodes)
}

fn chart() -> ScSceneDefinition {
    let mut nodes = vec![
        path(
            "M26 18H114 M26 28H114 M26 38H114",
            ScStyle::line().with_stroke_width(1.0).with_opacity(0.3),
        ),
        path(
            "M26 6V48H114",
            ScStyle::line().with_stroke_width(1.5).round_join(),
        ),
        path(
            "M32 40L50 30L68 34L86 20L106 12",
            ScStyle::line_accent()
                .round_join()
                .with_path_length_one()
                .center()
                .with_animation(story_e("scene-ch-l", E::Linear, draw_keys(0.02, 0.6))),
        ),
    ];
    for (i, (cx, cy, s)) in [
        (32.0, 40.0, 0.02),
        (50.0, 30.0, 0.16),
        (68.0, 34.0, 0.29),
        (86.0, 20.0, 0.45),
        (106.0, 12.0, 0.60),
    ]
    .into_iter()
    .enumerate()
    {
        nodes.push(circle(
            cx,
            cy,
            2.8,
            ScStyle::accent()
                .center()
                .with_animation(story(&format!("scene-ch-p{i}"), pop_at(s, 1.3, 0.88))),
        ));
    }
    scene("chart", nodes)
}

fn diagram() -> ScSceneDefinition {
    let mut nodes = vec![
        rect(16.0, 3.0, 32.0, 10.0, 2.0, ScStyle::paper()),
        rect(84.0, 3.0, 32.0, 10.0, 2.0, ScStyle::paper()),
        path("M24 8H40 M92 8H108", ScStyle::line().with_stroke_width(1.5)),
        path(
            "M32 14V53 M100 14V53",
            ScStyle::line()
                .with_stroke_width(1.2)
                .with_dash(&[2.0, 3.0])
                .with_opacity(0.6),
        ),
    ];
    for (i, (d, s)) in [
        ("M34 22H96", 0.04),
        ("M98 33H36", 0.28),
        ("M34 44H96", 0.52),
    ]
    .into_iter()
    .enumerate()
    {
        nodes.push(path(
            d,
            ScStyle::line_accent()
                .with_stroke_width(1.6)
                .with_path_length_one()
                .center()
                .with_animation(story_e(
                    &format!("scene-sq-m{i}"),
                    E::EaseInOut,
                    draw_keys(s, s + 0.14),
                )),
        ));
    }
    for (i, (d, s)) in [
        ("M92.5 19l3.5 3-3.5 3", 0.17),
        ("M39.5 30l-3.5 3 3.5 3", 0.41),
        ("M92.5 41l3.5 3-3.5 3", 0.65),
    ]
    .into_iter()
    .enumerate()
    {
        nodes.push(path(
            d,
            ScStyle::line_accent()
                .with_stroke_width(1.6)
                .round_join()
                .center()
                .with_animation(story(
                    &format!("scene-sq-h{i}"),
                    vec![
                        kf(0.0).opacity(0.0),
                        kf(s).opacity(0.0),
                        kf(s + 0.02).opacity(1.0),
                        kf(0.88).opacity(1.0),
                        kf(1.0).opacity(0.0),
                    ],
                )),
        ));
    }
    scene("diagram", nodes)
}

fn app() -> ScSceneDefinition {
    let mut nodes = vec![
        rect(26.0, 4.0, 80.0, 48.0, 4.0, ScStyle::paper()),
        path(
            "M26 13H106",
            ScStyle::line().with_stroke_width(1.0).with_opacity(0.5),
        ),
    ];
    nodes.extend(title_dots([31.0, 35.0, 39.0], 8.5, 1.3));
    nodes.extend([
        circle(
            66.0,
            27.0,
            9.0,
            ScStyle::stroke(C::BorderStrong, 1.5).with_dash(&[2.0, 2.0]),
        ),
        circle(
            66.0,
            27.0,
            9.0,
            ScStyle::accent()
                .with_opacity(0.75)
                .center()
                .with_animation(
                    anim(
                        "scene-ap-grow",
                        2.4,
                        E::EaseInOut,
                        vec![kf(0.0).scale(0.35), kf(1.0).scale(1.05)],
                    )
                    .alternate(),
                ),
        ),
        path(
            "M38 44H94",
            ScStyle::line().with_stroke_width(1.5).with_opacity(0.4),
        ),
        path(
            "M38 44H94",
            ScStyle::line_accent()
                .with_stroke_width(1.5)
                .left_center()
                .with_animation(
                    anim(
                        "scene-ap-fill",
                        2.4,
                        E::EaseInOut,
                        vec![kf(0.0).sx(0.15), kf(1.0).id()],
                    )
                    .alternate(),
                ),
        ),
        circle(
            46.0,
            44.0,
            3.5,
            ScStyle::fill(C::Surface)
                .with_stroke(C::Accent, 2.0)
                .center()
                .with_animation(
                    anim("scene-ap-knob", 2.4, E::EaseInOut, vec![kf(1.0).tx(48.0)]).alternate(),
                ),
        ),
    ]);
    scene("app", nodes)
}

fn custom_app() -> ScSceneDefinition {
    // A panel that grows in from `scale` between `start` and `end`, settling at `opacity`.
    let grow_keys = |start: f64, end: f64, opacity: f64| {
        vec![
            kf(0.0).scale(0.8).opacity(0.0),
            kf(start).scale(0.8).opacity(0.0),
            kf(end).id().opacity(opacity),
            kf(0.88).id().opacity(opacity),
            kf(1.0).opacity(0.0),
        ]
    };
    let ca_c = story("scene-ca-c", arrive_keys(0.0, 6.0, Some(0.38), 0.5, 0.88));
    let mut nodes = vec![
        rect(20.0, 4.0, 92.0, 48.0, 4.0, ScStyle::paper()),
        path(
            "M20 13H112",
            ScStyle::line().with_stroke_width(1.0).with_opacity(0.45),
        ),
    ];
    nodes.extend(title_dots([26.0, 31.0, 36.0], 8.5, 1.3));
    nodes.extend([
        rect(
            25.0,
            17.0,
            18.0,
            30.0,
            2.0,
            ScStyle::empty().center().with_animation(story(
                "scene-ca-nav",
                arrive_keys(-6.0, 0.0, Some(0.04), 0.16, 0.88),
            )),
        ),
        rect(
            47.0,
            17.0,
            28.0,
            13.0,
            2.0,
            ScStyle::accent()
                .with_opacity(0.28)
                .center()
                .with_animation(story("scene-ca-a", grow_keys(0.16, 0.28, 0.28))),
        ),
        rect(
            79.0,
            17.0,
            28.0,
            13.0,
            2.0,
            ScStyle::empty()
                .center()
                .with_animation(story("scene-ca-b", grow_keys(0.26, 0.38, 1.0))),
        ),
        rect(
            47.0,
            34.0,
            60.0,
            13.0,
            2.0,
            ScStyle::empty().center().with_animation(ca_c.clone()),
        ),
        path(
            "M52 40.5H82",
            ScStyle::line_accent()
                .with_stroke_width(1.5)
                .center()
                .with_animation(ca_c),
        ),
        circle(
            105.0,
            8.5,
            2.3,
            ScStyle::done()
                .center()
                .with_animation(story("scene-ca-live", pop_keys(0.54, 0.6, 1.4, 0.64, 0.88))),
        ),
    ]);
    scene("custom-app", nodes)
}

fn database() -> ScSceneDefinition {
    let mut nodes = vec![
        plain_group(vec![
            path("M16 15v26c0 3.3 8 6 18 6s18-2.7 18-6V15z", ScStyle::paper()),
            ellipse(34.0, 15.0, 18.0, 5.5, ScStyle::paper()),
            path(
                "M16 24c0 3 8 5.5 18 5.5S52 27 52 24 M16 33c0 3 8 5.5 18 5.5S52 36 52 33",
                ScStyle::line().with_stroke_width(1.3).with_opacity(0.55),
            ),
            ellipse(
                34.0,
                24.0,
                15.0,
                3.5,
                ScStyle::accent()
                    .with_opacity(0.35)
                    .center()
                    .with_animation(story_e(
                        "scene-db-scan",
                        E::EaseInOut,
                        vec![
                            kf(0.0).ty(-9.0).opacity(0.0),
                            kf(0.1).opacity(0.4),
                            kf(0.34).ty(9.0).opacity(0.4),
                            kf(0.44).id().opacity(0.35),
                            kf(0.88).id().opacity(0.35),
                            kf(1.0).opacity(0.0),
                        ],
                    )),
            ),
        ]),
        path(
            "M54 28H68",
            ScStyle::line_accent()
                .with_stroke_width(1.6)
                .with_path_length_one()
                .center()
                .with_animation(drawn_link("scene-db-link", 0.24, 0.26, 0.4)),
        ),
        rect(70.0, 9.0, 46.0, 38.0, 3.0, ScStyle::paper()),
        path(
            "M75 16H111",
            ScStyle::line_accent()
                .with_stroke_width(1.5)
                .with_opacity(0.65),
        ),
    ];
    for (i, (y, end, s)) in [(24.0, 108, 0.40), (32.0, 102, 0.48), (40.0, 106, 0.56)]
        .into_iter()
        .enumerate()
    {
        nodes.push(center_group(
            story(
                &format!("scene-db-r{i}"),
                arrive_keys(-5.0, 0.0, Some(s), s + 0.08, 0.88),
            ),
            vec![
                circle(
                    77.0,
                    y,
                    1.8,
                    if i == 0 {
                        ScStyle::accent()
                    } else {
                        ScStyle::done()
                    },
                ),
                path(
                    format!("M83 {}H{end}", fmt(y)),
                    ScStyle::line().with_stroke_width(1.5),
                ),
            ],
        ));
    }
    scene("database", nodes)
}

fn http() -> ScSceneDefinition {
    // A packet that rides from `start` to `end` along the wire, `dx` long.
    let packet = |start: f64, shown: f64, end: f64, gone: f64, dx: f64| {
        vec![
            kf(0.0).tx(0.0).opacity(0.0),
            kf(start).tx(0.0).opacity(0.0),
            kf(shown).opacity(1.0),
            kf(end).tx(dx).opacity(1.0),
            kf(gone).tx(dx).opacity(0.0),
            kf(1.0).tx(dx).opacity(0.0),
        ]
    };
    scene(
        "http",
        vec![
            rect(12.0, 14.0, 28.0, 28.0, 4.0, ScStyle::paper()),
            path("M18 24H30", ScStyle::line_accent().with_stroke_width(1.6)),
            path("M18 31H34", ScStyle::line().with_stroke_width(1.5)),
            path(
                "M43 22H89 M43 34H89",
                ScStyle::line()
                    .with_stroke_width(1.3)
                    .with_dash(&[2.0, 3.0])
                    .with_opacity(0.45),
            ),
            rect(
                44.0,
                19.0,
                12.0,
                6.0,
                3.0,
                ScStyle::accent().center().with_animation(story_e(
                    "scene-http-req",
                    E::EaseInOut,
                    packet(0.04, 0.1, 0.32, 0.38, 34.0),
                )),
            ),
            rect(
                76.0,
                31.0,
                12.0,
                6.0,
                3.0,
                ScStyle::done().center().with_animation(story_e(
                    "scene-http-res",
                    E::EaseInOut,
                    packet(0.4, 0.46, 0.68, 0.74, -34.0),
                )),
            ),
            center_group(
                story(
                    "scene-http-srv",
                    vec![
                        kf(0.0).id(),
                        kf(0.3).id(),
                        kf(0.38).scale(1.06),
                        kf(0.48).id(),
                        kf(1.0).id(),
                    ],
                ),
                vec![
                    rect(92.0, 14.0, 28.0, 28.0, 4.0, ScStyle::paper()),
                    path(
                        "M98 23H114 M98 29H110 M98 35H114",
                        ScStyle::line().with_stroke_width(1.5),
                    ),
                ],
            ),
            center_group(
                story("scene-http-ok", pop_keys(0.66, 0.72, 1.3, 0.76, 0.9)),
                done_badge(118.0, 15.0),
            ),
        ],
    )
}

fn pdf() -> ScSceneDefinition {
    let text_line = |d: &str, style: ScStyle, name: &str, start: f64, end: f64| {
        path(
            d,
            style.left_center().with_animation(story(
                name,
                vec![
                    kf(0.0).sx(0.0).opacity(0.0),
                    kf(start).sx(0.0).opacity(0.0),
                    kf(end).id().opacity(1.0),
                    kf(0.88).id().opacity(1.0),
                    kf(1.0).opacity(0.0),
                ],
            )),
        )
    };
    let body = || ScStyle::line().with_stroke_width(1.5);
    scene(
        "pdf",
        vec![
            path("M38 4h38l12 12v36H38z", ScStyle::paper().round_join()),
            path(
                "M76 4v12h12",
                ScStyle::line().with_stroke_width(1.3).round_join(),
            ),
            text_line(
                "M46 15H68",
                ScStyle::line_accent().with_stroke_width(1.8),
                "scene-pdf-l0",
                0.04,
                0.16,
            ),
            text_line("M46 23H80 M46 29H74", body(), "scene-pdf-l1", 0.14, 0.28),
            text_line("M46 35H78", body(), "scene-pdf-l2", 0.26, 0.38),
            center_group(
                story(
                    "scene-pdf-tag",
                    vec![
                        kf(0.0).scale(1.35).opacity(0.0),
                        kf(0.4).scale(1.35).opacity(0.0),
                        kf(0.48).scale(0.95).opacity(1.0),
                        kf(0.54).id().opacity(1.0),
                        kf(0.88).id().opacity(1.0),
                        kf(1.0).opacity(0.0),
                    ],
                ),
                vec![
                    rect(45.0, 40.0, 24.0, 9.0, 2.0, ScStyle::warm()),
                    text(57.0, 47.0, "PDF", 6.5, C::Surface),
                ],
            ),
            center_group(
                story("scene-pdf-done", pop_keys(0.56, 0.62, 1.3, 0.66, 0.88)),
                done_badge(88.0, 46.0),
            ),
        ],
    )
}

/// A helper that wakes at `s`: it swells from 0.8 and half opacity, then settles.
fn wake_keys(s: f64) -> Vec<Kf> {
    vec![
        kf(0.0).scale(0.8).opacity(0.45),
        kf(s).scale(0.8).opacity(0.45),
        kf(s + 0.08).scale(1.12).opacity(1.0),
        kf(s + 0.14).id().opacity(1.0),
        kf(0.88).id().opacity(1.0),
        kf(1.0).opacity(0.45),
    ]
}

/// A done badge that pops in at `s`.
fn ok_keys(s: f64) -> Vec<Kf> {
    vec![
        kf(0.0).scale(0.0),
        kf(s).scale(0.0),
        kf(s + 0.06).scale(1.3),
        kf(s + 0.1).scale(1.0),
        kf(0.88).scale(1.0),
        kf(1.0).scale(0.0),
    ]
}

/// A fan-out line, `width` wide, that appears at `visible_at` and is drawn by `drawn_at`.
fn fan_out(
    d: String,
    width: f64,
    name: &str,
    hidden_until: f64,
    visible_at: f64,
    drawn_at: f64,
) -> ScNode {
    path(
        d,
        ScStyle::line_accent()
            .with_stroke_width(width)
            .with_path_length_one()
            .center()
            .with_animation(drawn_link(name, hidden_until, visible_at, drawn_at)),
    )
}

fn subagent() -> ScSceneDefinition {
    let mut nodes = vec![
        path(
            "M34 28C56 28 62 15 92 15 M34 28C56 28 62 41 92 41",
            ScStyle::line()
                .with_stroke_width(1.3)
                .with_dash(&[2.5, 2.5])
                .with_opacity(0.45),
        ),
        fan_out(
            "M34 28C56 28 62 15 92 15".to_string(),
            1.8,
            "scene-sa-out0",
            0.04,
            0.06,
            0.24,
        ),
        fan_out(
            "M34 28C56 28 62 41 92 41".to_string(),
            1.8,
            "scene-sa-out1",
            0.14,
            0.16,
            0.34,
        ),
        circle(
            25.0,
            28.0,
            9.5,
            ScStyle::paper().with_stroke(C::Accent, 1.6),
        ),
        circle(25.0, 28.0, 3.6, ScStyle::accent()),
    ];
    for (i, (cy, s)) in [(15.0, 0.2), (41.0, 0.3)].into_iter().enumerate() {
        nodes.push(center_group(
            story(&format!("scene-sa-h{i}"), wake_keys(s)),
            vec![
                circle(100.0, cy, 7.5, ScStyle::paper().with_stroke(C::Accent, 1.5)),
                circle(100.0, cy, 2.6, ScStyle::accent()),
            ],
        ));
    }
    for (i, (cy, s)) in [(12.0, 0.48), (44.0, 0.58)].into_iter().enumerate() {
        nodes.push(center_group(
            story(&format!("scene-sa-ok{i}"), ok_keys(s)),
            done_badge(111.0, cy),
        ));
    }
    scene("subagent", nodes)
}

fn choices() -> ScSceneDefinition {
    let mut nodes: Vec<ScNode> = [5.0, 22.0, 39.0]
        .iter()
        .map(|&y| rect(30.0, y, 72.0, 12.0, 6.0, ScStyle::paper()))
        .collect();
    nodes.push(rect(
        30.0,
        22.0,
        72.0,
        12.0,
        6.0,
        ScStyle::accent()
            .with_fill_opacity(0.22)
            .center()
            .with_animation(story_e(
                "scene-cho-hl",
                E::EaseInOut,
                vec![
                    kf(0.0).ty(-17.0).opacity(1.0),
                    kf(0.14).ty(-17.0).opacity(1.0),
                    kf(0.24).id(),
                    kf(0.38).id(),
                    kf(0.48).ty(17.0),
                    kf(0.58).ty(17.0),
                    kf(0.68).id().opacity(1.0),
                    kf(0.94).id().opacity(1.0),
                    kf(1.0).id().opacity(0.0),
                ],
            )),
    ));
    nodes.extend(
        [11.0, 28.0, 45.0]
            .iter()
            .map(|&cy| circle(38.0, cy, 3.0, ScStyle::empty())),
    );
    nodes.extend([
        path(
            "M46 11H86 M46 28H92 M46 45H80",
            ScStyle::line().with_stroke_width(1.5),
        ),
        circle(
            38.0,
            28.0,
            1.8,
            ScStyle::accent().center().with_animation(story(
                "scene-cho-dot",
                pop_keys(0.76, 0.81, 1.3, 0.84, 0.94),
            )),
        ),
        center_group(
            story_e(
                "scene-cho-cur",
                E::EaseInOut,
                vec![
                    kf(0.0).tx(16.0).ty(16.0).opacity(0.0),
                    kf(0.56).tx(16.0).ty(16.0).opacity(0.0),
                    kf(0.7).id().opacity(1.0),
                    kf(0.74).scale(0.8),
                    kf(0.78).id().opacity(1.0),
                    kf(0.94).id().opacity(1.0),
                    kf(1.0).opacity(0.0),
                ],
            ),
            vec![path("M94 30v9l2.6-2.4 3.6-.2z", ScStyle::fill(C::Text))],
        ),
    ]);
    scene("choices", nodes)
}

/// `script`: a Code Mode `run_script` call fanning out to tools in parallel.
fn script() -> ScSceneDefinition {
    let rows = [10.0, 22.0, 34.0, 46.0];
    let connector = |cy: f64| format!("M54 28C72 28 78 {} 95 {}", fmt(cy), fmt(cy));
    let mut nodes = vec![path(
        rows.map(connector).join(" "),
        ScStyle::line()
            .with_stroke_width(1.3)
            .with_dash(&[2.5, 2.5])
            .with_opacity(0.45),
    )];
    for (i, (cy, s)) in rows.into_iter().zip([0.04, 0.1, 0.16, 0.22]).enumerate() {
        nodes.push(fan_out(
            connector(cy),
            1.6,
            &format!("scene-js-out{i}"),
            s,
            s + 0.02,
            s + 0.18,
        ));
    }
    nodes.extend([
        rect(
            10.0,
            10.0,
            44.0,
            36.0,
            5.0,
            ScStyle::paper().with_stroke(C::Accent, 1.5),
        ),
        path(
            "M19 18c-2 0-3 1-3 3v4.5c0 1.5-1 2.5-2 2.5 1 0 2 1 2 2.5v4.5c0 2 1 3 3 3 M45 18c2 0 3 1 3 3v4.5c0 1.5 1 2.5 2 2.5-1 0-2 1-2 2.5v4.5c0 2-1 3-3 3",
            ScStyle::line_accent().with_stroke_width(1.4),
        ),
        path(
            "M22 22H38 M25 28H42 M22 34H33",
            ScStyle::line().with_stroke_width(1.5),
        ),
    ]);
    for (i, (cy, s)) in rows.into_iter().zip([0.2, 0.26, 0.32, 0.38]).enumerate() {
        nodes.push(center_group(
            story(&format!("scene-js-node{i}"), wake_keys(s)),
            vec![
                rect(
                    96.0,
                    cy - 5.0,
                    10.0,
                    10.0,
                    2.5,
                    ScStyle::paper().with_stroke(C::Accent, 1.4),
                ),
                rect(99.0, cy - 2.0, 4.0, 4.0, 1.0, ScStyle::accent()),
            ],
        ));
    }
    for (i, (cy, s)) in rows.into_iter().zip([0.5, 0.56, 0.68, 0.74]).enumerate() {
        nodes.push(center_group(
            story(&format!("scene-js-ok{i}"), ok_keys(s)),
            done_badge(110.0, cy - 4.0),
        ));
    }
    scene("script", nodes)
}
