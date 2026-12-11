//! The catalog against `protocol/activity-scenes/fixtures.json` (every kind defined, every
//! animation's timing and stops as the web had them), plus spot checks of nodes and paths copied
//! from the Swift catalog this was ported from.

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde_json::Value;

use super::*;

fn fixtures() -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../protocol/activity-scenes/fixtures.json");
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_str(&text).expect("fixtures.json parses")
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .expect("an array")
        .iter()
        .map(|s| s.as_str().expect("a string").to_string())
        .collect()
}

fn definition(kind: &str) -> ScSceneDefinition {
    activity_scene_definitions()
        .into_iter()
        .find(|d| d.kind == kind)
        .unwrap_or_else(|| panic!("no definition for {kind}"))
}

fn collect_animations<'a>(nodes: &'a [ScNode], out: &mut Vec<&'a ScAnimation>) {
    for node in nodes {
        match node {
            ScNode::Rect { style, .. }
            | ScNode::Circle { style, .. }
            | ScNode::Ellipse { style, .. }
            | ScNode::Line { style, .. }
            | ScNode::Polyline { style, .. }
            | ScNode::Polygon { style, .. }
            | ScNode::Path { style, .. }
            | ScNode::Text { style, .. } => out.extend(style.animation.as_ref()),
            ScNode::Group { style, children } => {
                out.extend(style.animation.as_ref());
                collect_animations(children, out);
            }
            ScNode::Viewport { children, .. } => collect_animations(children, out),
        }
    }
}

fn animations(def: &ScSceneDefinition) -> Vec<&ScAnimation> {
    let mut out: Vec<&ScAnimation> = def.root_animation.iter().collect();
    collect_animations(&def.nodes, &mut out);
    out
}

/// `MotionEasing.cssName`.
fn css_easing(e: &ScEasing) -> String {
    match e {
        ScEasing::Linear => "linear".into(),
        ScEasing::Ease => "ease".into(),
        ScEasing::EaseIn => "ease-in".into(),
        ScEasing::EaseOut => "ease-out".into(),
        ScEasing::EaseInOut => "ease-in-out".into(),
        ScEasing::CubicBezier { x1, y1, x2, y2 } => format!(
            "cubic-bezier({}, {}, {}, {})",
            fmt(*x1),
            fmt(*y1),
            fmt(*x2),
            fmt(*y2)
        ),
        ScEasing::Steps { count } => format!("steps({count})"),
    }
}

fn css_direction(d: ScDirection) -> &'static str {
    match d {
        ScDirection::Normal => "normal",
        ScDirection::Reverse => "reverse",
        ScDirection::Alternate => "alternate",
        ScDirection::AlternateReverse => "alternate-reverse",
    }
}

fn css_fill_mode(f: ScFillMode) -> &'static str {
    match f {
        ScFillMode::None => "none",
        ScFillMode::Forwards => "forwards",
        ScFillMode::Backwards => "backwards",
        ScFillMode::Both => "both",
    }
}

/// `MotionAnimation.keyframeStopsPercent`: unique stops in percent, rounded to 1/1000.
fn stops_percent(a: &ScAnimation) -> Vec<f64> {
    let mut seen: Vec<f64> = Vec::new();
    for k in &a.keyframes {
        let pct = (k.offset * 100.0 * 1000.0).round() / 1000.0;
        if !seen.iter().any(|s| (s - pct).abs() < 1e-6) {
            seen.push(pct);
        }
    }
    seen.sort_by(f64::total_cmp);
    seen
}

#[test]
fn defines_every_unique_scene_once_and_no_alias() {
    let fx = fixtures();
    let defs = activity_scene_definitions();
    let kinds: Vec<&str> = defs.iter().map(|d| d.kind.as_str()).collect();

    let unique: BTreeSet<String> = strings(&fx["uniqueScenes"]).into_iter().collect();
    let defined: BTreeSet<String> = kinds.iter().map(|k| k.to_string()).collect();
    assert_eq!(defined, unique);
    assert_eq!(kinds.len(), unique.len(), "a kind is defined twice");

    let all: BTreeSet<String> = strings(&fx["kinds"]).into_iter().collect();
    for alias in fx["splitAliases"].as_object().expect("an object").keys() {
        assert!(all.contains(alias));
        assert!(
            !defined.contains(alias),
            "split alias {alias} has a definition"
        );
    }
}

#[test]
fn definitions_come_in_catalog_order() {
    let kinds: Vec<String> = activity_scene_definitions()
        .into_iter()
        .map(|d| d.kind)
        .collect();
    assert_eq!(kinds.first().map(String::as_str), Some("thinking"));
    assert_eq!(kinds.last().map(String::as_str), Some("machine"));
    let pos = |k: &str| kinds.iter().position(|x| x == k).unwrap();
    // Core, creation, tools, then the feature scenes.
    assert!(pos("video") < pos("image"));
    assert!(pos("finance-sort") < pos("persona"));
    assert!(pos("script") < pos("mail"));
    assert_eq!(activity_scene_definitions(), activity_scene_definitions());
}

#[test]
fn animations_match_the_fixtures() {
    let fx = fixtures();
    let specs = fx["animations"].as_object().expect("an object");
    let mut seen = BTreeSet::new();
    for def in activity_scene_definitions() {
        let anims = animations(&def);
        assert!(!anims.is_empty(), "{} has no animations", def.kind);
        for a in anims {
            seen.insert(a.name.clone());
            let spec = specs
                .get(&a.name)
                .unwrap_or_else(|| panic!("unknown animation {} in {}", a.name, def.kind));
            if a.name == "scene-bar" && def.kind == "runs" {
                assert!(
                    [2.6, 3.7, 3.1].contains(&a.duration),
                    "runs bar {}",
                    a.duration
                );
            } else {
                let duration = spec["duration"].as_f64().unwrap();
                assert!((a.duration - duration).abs() < 1e-6, "{} duration", a.name);
            }
            assert_eq!(css_easing(&a.easing), spec["easing"], "{} easing", a.name);
            let directions = match spec.get("directions") {
                Some(list) => strings(list),
                None => vec![spec["direction"].as_str().unwrap().to_string()],
            };
            assert!(
                directions.iter().any(|d| d == css_direction(a.direction)),
                "{} direction",
                a.name
            );
            assert_eq!(
                css_fill_mode(a.fill_mode),
                spec["fillMode"],
                "{} fill",
                a.name
            );
            let stops: Vec<f64> = spec["stops"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s.as_f64().unwrap())
                .collect();
            assert_eq!(stops_percent(a), stops, "{} stops", a.name);
        }
    }
    let expected: BTreeSet<String> = specs.keys().cloned().collect();
    assert_eq!(seen, expected);
}

#[test]
fn keyframes_are_sorted_by_offset() {
    for def in activity_scene_definitions() {
        for a in animations(&def) {
            assert!(
                a.keyframes.windows(2).all(|w| w[0].offset <= w[1].offset),
                "{} in {}",
                a.name,
                def.kind
            );
        }
    }
}

#[test]
fn fmt_prints_coordinates_like_swift() {
    assert_eq!(fmt(2.0), "2");
    assert_eq!(fmt(-0.0), "0");
    assert_eq!(fmt(-3.0), "-3");
    assert_eq!(fmt(19.5), "19.5");
    assert_eq!(fmt(-4.5), "-4.5");
    assert_eq!(fmt(0.1 + 0.2), "0.3");
    assert_eq!(fmt(1.375), "1.375");
    assert_eq!(fmt(1.0 / 3.0), "0.333333");
    assert_eq!(fmt(99.999_999_9), "100");
    assert_eq!(fmt(1_234_567.5), "1.23457e+06");
    assert_eq!(fmt(0.000_012_5), "1.25e-05");
    assert_eq!(fmt(0.000_125), "0.000125");
}

#[test]
fn geometry_helpers_match_the_swift_paths() {
    assert_eq!(
        sparkle_path(122.0, 12.0, 6.0),
        "M122 6l1.5 4.5l4.5 1.5l-4.5 1.5l-1.5 4.5l-1.5 -4.5l-4.5 -1.5l4.5 -1.5z"
    );
    assert_eq!(
        sparkle_path(108.0, 8.0, 5.5),
        "M108 2.5l1.375 4.125l4.125 1.375l-4.125 1.375l-1.375 4.125l-1.375 -4.125l-4.125 -1.375l4.125 -1.375z"
    );
    assert_eq!(
        done_badge(22.0, 28.0),
        vec![
            circle(22.0, 28.0, 5.5, ScStyle::done()),
            path("M19.6 28l1.7 1.7 3.2-3.4", check_stroke(1.6)),
        ]
    );
    let ScNode::Path { d, .. } = &folder_nodes(51.0)[2] else {
        panic!("folder lines are a path");
    };
    assert_eq!(d, "M57 28H73 M57 35H67");
}

fn paths(nodes: &[ScNode], out: &mut Vec<String>) {
    for node in nodes {
        match node {
            ScNode::Path { d, .. } => out.push(d.clone()),
            ScNode::Group { children, .. } | ScNode::Viewport { children, .. } => {
                paths(children, out)
            }
            _ => {}
        }
    }
}

fn all_paths(kind: &str) -> Vec<String> {
    let mut out = Vec::new();
    paths(&definition(kind).nodes, &mut out);
    out
}

#[test]
fn computed_paths_match_the_swift_catalog() {
    let has = |kind: &str, d: &str| {
        assert!(
            all_paths(kind).iter().any(|p| p == d),
            "{kind} has no path {d:?}"
        )
    };
    has("ticket-lookup", "M47 43l2.5-2.5 2.5 2.5-2.5 2.5z");
    has("ticket-lookup", "M56 13H72");
    has("research", "M91 28L70 21");
    has("mail", "M88 26.5H102");
    has(
        "calendar",
        "M22 11.5H30 M42 11.5H50 M62 11.5H70 M82 11.5H90 M102 11.5H110",
    );
    has("sheets", "M27 29.5H39 M49 29.5H58 M71 29.5H82 M93 29.5H101");
    has("recall", "M30 34.5C54 34.5 56 28 80 28");
    has("skills", "M42 27.5C52 27.5 52 28 60 28");
    has("machine", "M46 19.8l2.4 2.2-2.4 2.2");
    has(
        "persona",
        "M32 35.5l1.125 3.375l3.375 1.125l-3.375 1.125l-1.125 3.375l-1.125 -3.375l-3.375 -1.125l3.375 -1.125z",
    );
}

#[test]
fn spot_checks_match_the_swift_catalog() {
    // thinking: the breathing ring.
    let thinking = definition("thinking");
    let ScNode::Circle { cx, cy, r, style } = &thinking.nodes[0] else {
        panic!("thinking starts with a circle");
    };
    assert_eq!((*cx, *cy, *r), (66.0, 28.0, 21.0));
    assert_eq!(style.fill, None);
    assert_eq!(style.stroke, Some(ScColorToken::Accent));
    assert_eq!((style.stroke_opacity, style.stroke_width), (0.3, 1.5));
    assert_eq!(style.transform_origin, ScTransformOrigin::Center);
    let breathe = style.animation.as_ref().unwrap();
    assert_eq!(breathe.name, "scene-breathe");
    assert_eq!(breathe.keyframes.len(), 1);
    let k = &breathe.keyframes[0];
    assert_eq!(k.offset, 0.5);
    assert_eq!(k.opacity, Some(0.55));
    let t = k.transform.unwrap();
    assert_eq!((t.tx, t.ty, t.sx, t.sy), (0.0, 0.0, 1.12, 1.12));

    // image: a root blur and twelve staggered tiles.
    let image = definition("image");
    assert_eq!(
        image.root_animation.as_ref().map(|a| a.name.as_str()),
        Some("scene-focus")
    );
    assert_eq!(image.nodes.len(), 13);
    let ScNode::Rect {
        x, y, style: tile, ..
    } = &image.nodes[7]
    else {
        panic!("tile 6 is a rect");
    };
    assert_eq!((*x, *y), (67.0, 22.0));
    assert_eq!(tile.fill, Some(ScColorToken::Accent));
    assert_eq!(tile.opacity, 0.78);
    assert_eq!(tile.animation.as_ref().unwrap().delay, 0.48);

    // runs: each bar rests part-filled and runs at its own speed.
    let runs = definition("runs");
    let ScNode::Group { children, .. } = &runs.nodes[1] else {
        panic!("a run is a group");
    };
    let ScNode::Path { d, style } = &children[3] else {
        panic!("the run's bar is a path");
    };
    assert_eq!(d, "M34 28H106");
    assert_eq!(style.base_transform.sx, 0.5);
    assert_eq!(style.stroke, Some(ScColorToken::StateDone));
    let bar = style.animation.as_ref().unwrap();
    assert_eq!((bar.duration, bar.direction), (3.7, ScDirection::Alternate));

    // audio-render: bar geometry is computed, so it keeps the float noise Swift had.
    let audio = definition("audio-render");
    let ScNode::Group { children, .. } = &audio.nodes[1] else {
        panic!("a bar is a group");
    };
    assert_eq!(
        children[0],
        rect(23.0, 16.1, 4.5, 0.35 * 28.0, 2.0, ScStyle::empty())
    );

    // finance: the coin's label.
    assert!(matches!(
        &definition("finance").nodes.last(),
        Some(ScNode::Group { children, .. })
            if children[1] == ScNode::Text {
                x: 112.0,
                y: 17.5,
                string: "$".into(),
                font_size: 10.0,
                font_weight: 700,
                anchor: ScTextAnchor::Middle,
                fill: ScColorToken::Surface,
                style: ScStyle::none(),
            }
    ));

    // web: the lens orbits the globe's center and counter-spins about its own.
    let web = definition("web");
    let ScNode::Group { style, children } = &web.nodes[3] else {
        panic!("the orbit is a group");
    };
    assert_eq!(
        style.transform_origin,
        ScTransformOrigin::Point { x: 66.0, y: 28.0 }
    );
    let ScNode::Group { style: inner, .. } = &children[0] else {
        panic!("the lens is a group");
    };
    assert_eq!(
        inner.animation.as_ref().unwrap().direction,
        ScDirection::Reverse
    );

    // ticket-lookup: cards pull in on the motion ease.
    let lookup = definition("ticket-lookup");
    let ScNode::Group { style, .. } = &lookup.nodes[3] else {
        panic!("a card is a group");
    };
    let pull = style.animation.as_ref().unwrap();
    assert_eq!(pull.easing, MOTION_EASE);
    assert_eq!(pull.fill_mode, ScFillMode::Both);
}
