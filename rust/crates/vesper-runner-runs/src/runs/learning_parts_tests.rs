//! Tests of `learning_parts.rs` and the part-aware outline logic.

use super::*;
use crate::runs::learning::{
    CourseLesson, CoursePart, CourseTerm, CourseUnit, LEARNING_MAX_LESSONS, OutlineEdit,
    OutlineEditUnit, merge_part_outline, studyable_units,
};

fn lesson(key: &str, prereqs: &[&str]) -> CourseLesson {
    CourseLesson {
        key: key.to_owned(),
        title: key.to_uppercase(),
        objectives: vec![format!("Explain {key}")],
        prereqs: prereqs.iter().map(|p| (*p).to_owned()).collect(),
        minutes: 5,
        known: false,
    }
}

fn outline(units: Vec<Vec<CourseLesson>>) -> CourseOutline {
    let mut o = CourseOutline {
        summary: "s".into(),
        ..CourseOutline::default()
    };
    for (i, ls) in units.into_iter().enumerate() {
        o.units.push(CourseUnit {
            title: format!("Unit {}", (b'A' + i as u8) as char),
            question: "q".into(),
            lessons: ls,
            ..CourseUnit::default()
        });
    }
    o
}

fn two_parts() -> Vec<CoursePart> {
    vec![
        CoursePart {
            title: "Foundations".into(),
            summary: "s".into(),
            minutes: 300,
        },
        CoursePart {
            title: "Practice".into(),
            summary: "s".into(),
            minutes: 300,
        },
    ]
}

fn course_with(state: &str, part: i32, budget: i32, o: &CourseOutline) -> LearningCourse {
    LearningCourse {
        id: Uuid::new_v4(),
        workspace_id: Uuid::new_v4(),
        user_id: Uuid::new_v4(),
        chat_id: Uuid::new_v4(),
        research_job_id: None,
        topic: String::new(),
        goal: String::new(),
        level: String::new(),
        minutes_budget: budget,
        state: state.into(),
        error: String::new(),
        round: 0,
        max_sources: 0,
        max_minutes: 0,
        max_cost_micros: None,
        outline: Some(serde_json::to_value(o).unwrap()),
        current_lesson: String::new(),
        created_at: chrono::Utc::now(),
        ready_at: None,
        part,
        origin_chat_id: None,
        origin_run_id: None,
    }
}

fn err_text<T>(r: Result<T, AppError>) -> String {
    r.err().map(|e| e.to_string()).unwrap_or_default()
}

#[test]
fn outline_caps_are_per_part() {
    let a = (0..LEARNING_MAX_LESSONS)
        .map(|i| lesson(&format!("a{}", "x".repeat(i)), &[]))
        .collect();
    let b = (0..LEARNING_MAX_LESSONS)
        .map(|i| lesson(&format!("b{}", "x".repeat(i)), &[]))
        .collect();
    let mut o = outline(vec![a, b]);
    o.parts = two_parts();
    o.units[1].part = 1;
    o.validate().expect("20 lessons in each part");
    o.units[1].part = 0;
    assert!(err_text(o.validate()).contains("at most"), "40 in one part");
    o.units[0].part = 1;
    o.units[1].part = 0;
    assert!(
        err_text(o.validate()).contains("wrong part"),
        "parts out of order"
    );
    let mut o = outline(vec![vec![lesson("a", &[])]]);
    o.parts = two_parts()[..1].to_vec();
    assert!(err_text(o.validate()).contains("parts"), "one part");
}

#[test]
fn merge_part_outline_joins_parts() {
    let mut first = outline(vec![vec![lesson("a", &[])]]);
    first.parts = two_parts();

    // A long module's first outline must plan its parts; a short one has none.
    let empty = CourseOutline::default();
    let e = err_text(merge_part_outline(
        &course_with("scoping", 0, 1200, &empty),
        outline(vec![vec![lesson("a", &[])]]),
    ));
    assert!(e.contains("parts"), "long without parts: {e}");
    let short = merge_part_outline(&course_with("scoping", 0, 180, &empty), first.clone()).unwrap();
    assert!(short.parts.is_empty(), "short: {:?}", short.parts);
    let mut long = merge_part_outline(&course_with("scoping", 0, 1200, &empty), first).unwrap();
    assert_eq!(long.parts.len(), 2);
    long.glossary = vec![CourseTerm {
        term: "Tuple".into(),
        definition: "d".into(),
    }];

    // The next part joins what's built: it may build on earlier lessons, but
    // can't reuse their keys, and a resubmission replaces only its own units.
    let c = course_with("scoping", 1, 1200, &long);
    let mut next = outline(vec![vec![lesson("b", &["a"])]]);
    next.units[0].title = "Later".into();
    next.parts = vec![CoursePart {
        title: "ignored".into(),
        ..CoursePart::default()
    }];
    next.glossary = vec![
        CourseTerm {
            term: "tuple".into(),
            definition: "again".into(),
        },
        CourseTerm {
            term: "Vacuum".into(),
            definition: "d".into(),
        },
    ];
    let merged = merge_part_outline(&c, next).unwrap();
    assert_eq!(merged.units.len(), 2);
    assert_eq!(merged.units[1].part, 1);
    assert_eq!(merged.parts[1].title, "Practice");
    assert_eq!(merged.glossary.len(), 2);
    let c = course_with("scoping", 1, 1200, &merged);
    let mut again = outline(vec![vec![lesson("c", &["a"])]]);
    again.units[0].title = "Redo".into();
    let merged = merge_part_outline(&c, again).unwrap();
    assert!(
        merged.units.len() == 2 && merged.units[1].title == "Redo",
        "resubmitted"
    );
    let mut reused = outline(vec![vec![lesson("a", &[])]]);
    reused.units[0].title = "Later".into();
    let e = err_text(merge_part_outline(&c, reused));
    assert!(e.contains("used twice"), "reused key: {e}");
}

#[test]
fn studyable_units_and_apply_keep_earlier_parts() {
    let mut o = outline(vec![
        vec![lesson("a", &[])],
        vec![lesson("b", &["a"]), lesson("c", &[])],
    ]);
    o.parts = two_parts();
    o.units[1].part = 1;
    for (state, part, want) in [
        ("authoring", 0, 0),
        ("ready", 0, 2),
        ("outline_ready", 1, 1),
        ("scoping", 1, 1),
        ("ready", 1, 2),
    ] {
        let c = course_with(state, part, 0, &CourseOutline::default());
        assert_eq!(studyable_units(&c, &o), want, "{state} part {part}");
    }

    let got = o
        .apply(
            &OutlineEdit {
                units: vec![OutlineEditUnit {
                    title: "Unit B".into(),
                    lessons: vec!["c".into(), "b".into()],
                }],
                known: vec!["c".into()],
            },
            1,
        )
        .unwrap();
    assert!(got.units.len() == 2 && got.units[0].title == "Unit A");
    assert!(
        got.units[1].part == 1
            && got.units[1].lessons[0].key == "c"
            && got.units[1].lessons[0].known
    );
    // An earlier part's units and lessons can't be touched from a later one.
    assert!(
        o.apply(
            &OutlineEdit {
                units: vec![OutlineEditUnit {
                    title: "Unit A".into(),
                    lessons: vec!["a".into()],
                }],
                known: vec![],
            },
            1
        )
        .is_err(),
        "edited an earlier part's unit"
    );
    assert!(
        o.apply(
            &OutlineEdit {
                units: vec![OutlineEditUnit {
                    title: "Unit B".into(),
                    lessons: vec!["b".into(), "c".into()],
                }],
                known: vec!["a".into()],
            },
            1
        )
        .is_err(),
        "marked an earlier part's lesson known"
    );
    assert_eq!(o.active_units(1), [1]);
}
