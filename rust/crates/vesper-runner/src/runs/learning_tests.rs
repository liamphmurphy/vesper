//! Tests of `learning.go`, `learning_content.go` and `learning_prompts.go`
//! (Go `learning_test.go`).

use std::collections::{HashMap, HashSet};

use chrono::Utc;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::*;
use crate::runs::learning_content::{
    LEARNING_BODY_RUNES, LEARNING_MAX_VISUALS, LessonBlock, LessonCheckInput, LessonSubmission,
    LessonVisualChecker, check_options, grade_check, lesson_progress, reveal_check,
};
use crate::runs::learning_prompts::tutor_lesson_text;
use crate::store::models::{LearningAttempt, LearningCheck};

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

fn err_text(r: Result<(), AppError>) -> String {
    r.err().map(|e| e.to_string()).unwrap_or_default()
}

#[test]
fn outline_validate_order() {
    let cases: Vec<(&str, CourseOutline, &str)> = vec![
        (
            "ok",
            outline(vec![vec![lesson("a", &[])], vec![lesson("b", &["a"])]]),
            "",
        ),
        (
            "later",
            outline(vec![vec![lesson("b", &["a"]), lesson("a", &[])]]),
            "can't come before",
        ),
        (
            "cycle",
            outline(vec![vec![lesson("a", &["b"]), lesson("b", &["a"])]]),
            "can't come before",
        ),
        (
            "self",
            outline(vec![vec![lesson("a", &["a"])]]),
            "depend on itself",
        ),
        (
            "unknown",
            outline(vec![vec![lesson("a", &["z"])]]),
            "isn't in the outline",
        ),
        (
            "duplicate",
            outline(vec![vec![lesson("a", &[]), lesson("a", &[])]]),
            "used twice",
        ),
        (
            "bad key",
            outline(vec![vec![lesson("Not A Slug", &[])]]),
            "valid key",
        ),
        ("empty unit", outline(vec![vec![]]), "no lessons"),
        (
            "too many",
            outline(vec![vec![], vec![], vec![], vec![], vec![], vec![]]),
            "units",
        ),
    ];
    for (name, mut o, want) in cases {
        let got = err_text(o.validate());
        if want.is_empty() {
            assert_eq!(got, "", "{name}");
        } else {
            assert!(got.contains(want), "{name}: got {got:?}, want {want:?}");
        }
    }
}

#[test]
fn outline_validate_lesson_cap() {
    let ls = (0..=LEARNING_MAX_LESSONS)
        .map(|i| lesson(&format!("l{}", "x".repeat(i)), &[]))
        .collect();
    let mut o = outline(vec![ls]);
    assert!(err_text(o.validate()).contains("at most"));
}

#[test]
fn outline_apply() {
    let o = outline(vec![
        vec![lesson("a", &[]), lesson("b", &["a"])],
        vec![lesson("c", &[])],
    ]);
    let units = |lists: &[&[&str]]| -> Vec<OutlineEditUnit> {
        lists
            .iter()
            .enumerate()
            .map(|(i, l)| OutlineEditUnit {
                title: o.units[i].title.clone(),
                lessons: l.iter().map(|k| (*k).to_owned()).collect(),
            })
            .collect()
    };
    let got = o
        .apply(
            &OutlineEdit {
                units: units(&[&["a"], &["c", "b"]]),
                known: vec!["a".into()],
            },
            0,
        )
        .unwrap();
    assert!(got.find("a").unwrap().known);
    assert!(!got.find("b").unwrap().known);
    assert_eq!(got.units[1].lessons[0].key, "c");
    let e = o
        .apply(
            &OutlineEdit {
                units: units(&[&["b", "a"], &["c"]]),
                known: vec![],
            },
            0,
        )
        .unwrap_err();
    assert!(e.to_string().contains("can't come before"), "reorder: {e}");
    assert!(
        o.apply(
            &OutlineEdit {
                units: units(&[&["b"], &["c"]]),
                known: vec![],
            },
            0
        )
        .is_err(),
        "removing a prerequisite must be refused"
    );
    assert!(
        o.apply(
            &OutlineEdit {
                units: vec![OutlineEditUnit {
                    title: o.units[0].title.clone(),
                    lessons: vec!["new".into()],
                }],
                known: vec![],
            },
            0
        )
        .is_err(),
        "an edit can't bring in a new lesson"
    );
}

#[test]
fn active_units_skip_all_known() {
    let mut a = lesson("a", &[]);
    a.known = true;
    let o = outline(vec![vec![a], vec![lesson("b", &[])]]);
    assert_eq!(o.active_units(0), [1]);
}

fn valid_lesson() -> LessonSubmission {
    LessonSubmission {
        key: "a".into(),
        blocks: vec![LessonBlock {
            kind: "text".into(),
            text: "x".into(),
            provenance: "sourced".into(),
            sources: vec![1],
            ..LessonBlock::default()
        }],
        checks: vec![LessonCheckInput {
            objective: "o".into(),
            kind: "mcq".into(),
            prompt: "p".into(),
            options: vec!["x".into(), "y".into(), "z".into()],
            answer: "x".into(),
            explanation: "e".into(),
            ..LessonCheckInput::default()
        }],
        ..LessonSubmission::default()
    }
}

fn diagram_block() -> LessonBlock {
    LessonBlock {
        kind: "diagram".into(),
        text: r#"<svg viewBox="0 0 9 9"><rect fill="var(--viz-panel)"/></svg>"#.into(),
        alt: "A box".into(),
        provenance: "model_knowledge".into(),
        ..LessonBlock::default()
    }
}

/// Stands in for `visuals.go`'s checks, which are ported separately: an SVG
/// must be closed, a chart must be JSON with a type.
struct StubVisuals;

impl LessonVisualChecker for StubVisuals {
    fn check_diagram(&self, source: &str, _steps: usize) -> Result<(), String> {
        if source.trim_end().ends_with("</svg>") {
            Ok(())
        } else {
            Err("the SVG isn't well formed".into())
        }
    }

    fn check_chart(&self, source: &str) -> Result<(), String> {
        match serde_json::from_str::<serde_json::Value>(source) {
            Ok(v) if v.get("type").is_some() => Ok(()),
            _ => Err("the chart spec isn't valid".into()),
        }
    }
}

fn validate(
    l: &mut LessonSubmission,
    objectives: &[&str],
    sources: &[i64],
) -> Result<(), AppError> {
    let objectives: Vec<String> = objectives.iter().map(|o| (*o).to_owned()).collect();
    let sources: HashSet<i64> = sources.iter().copied().collect();
    l.validate(&objectives, &sources, Some(&StubVisuals))
}

#[test]
fn lesson_visuals_dont_eat_text_budget() {
    let mut l = valid_lesson();
    l.blocks[0].text = "x".repeat(LEARNING_BODY_RUNES);
    l.blocks.push(diagram_block());
    validate(&mut l, &["o"], &[1]).unwrap();
}

#[test]
fn a_visual_is_refused_without_a_checker() {
    let mut l = valid_lesson();
    l.blocks.push(diagram_block());
    let sources: HashSet<i64> = [1].into();
    let e = l
        .validate(&["o".to_owned()], &sources, None)
        .unwrap_err()
        .to_string();
    assert!(e.contains("aren't available"), "{e}");
}

#[test]
fn tutor_lesson_text_drops_markup() {
    let got = tutor_lesson_text(
        r#"[{"kind":"text","text":"keep"},{"kind":"diagram","text":"<svg>huge</svg>","alt":"A box"}]"#,
    );
    assert!(
        got.contains("keep") && got.contains("A box") && !got.contains("huge"),
        "{got}"
    );
    assert_eq!(tutor_lesson_text("not json"), "not json");
}

#[test]
fn lesson_validate() {
    type Edit = fn(&mut LessonSubmission);
    let step_through = |l: &mut LessonSubmission| {
        let mut b = diagram_block();
        b.text = r#"<svg viewBox="0 0 9 9"><g data-step="2"/></svg>"#.into();
        b.steps = vec!["one".into(), "two".into()];
        l.blocks.push(b);
    };
    let cases: Vec<(&str, Edit, &str)> = vec![
        ("ok", |_| {}, ""),
        (
            "no provenance",
            |l| l.blocks[0].provenance = String::new(),
            "provenance",
        ),
        (
            "sourced no cites",
            |l| l.blocks[0].sources = vec![],
            "cites no sources",
        ),
        (
            "invented source",
            |l| l.blocks[0].sources = vec![9],
            "no source 9",
        ),
        (
            "key not an option",
            |l| l.checks[0].answer = "q".into(),
            "exactly one",
        ),
        (
            "two options",
            |l| l.checks[0].options = vec!["x".into(), "y".into()],
            "at least 3",
        ),
        (
            "repeat option",
            |l| l.checks[0].options = vec!["x".into(), "x".into(), "y".into()],
            "repeated",
        ),
        (
            "wrong objective",
            |l| l.checks[0].objective = "other".into(),
            "word for word",
        ),
        (
            "short no rubric",
            |l| {
                l.checks[0].kind = "short".into();
                l.checks[0].rubric = String::new();
            },
            "rubric",
        ),
        ("no checks", |l| l.checks = vec![], "checks"),
        ("diagram", |l| l.blocks.push(diagram_block()), ""),
        ("step-through", step_through, ""),
        (
            "chart",
            |l| {
                let mut b = diagram_block();
                b.kind = "chart".into();
                b.text =
                    r#"{"type":"bar","categories":["a"],"series":[{"name":"s","values":[1]}]}"#
                        .into();
                l.blocks.push(b);
            },
            "",
        ),
        (
            "diagram no alt",
            |l| {
                let mut b = diagram_block();
                b.alt = " ".into();
                l.blocks.push(b);
            },
            "alt text",
        ),
        (
            "diagram no provenance",
            |l| {
                let mut b = diagram_block();
                b.provenance = String::new();
                l.blocks.push(b);
            },
            "diagram block 1 needs a provenance",
        ),
        (
            "diagram bad source",
            |l| {
                let mut b = diagram_block();
                b.provenance = "sourced".into();
                b.sources = vec![9];
                l.blocks.push(b);
            },
            "no source 9",
        ),
        (
            "diagram bad svg",
            |l| {
                let mut b = diagram_block();
                b.text = r#"<svg viewBox="0 0 1 1">"#.into();
                l.blocks.push(b);
            },
            "diagram block 1: the SVG",
        ),
        (
            "one step",
            |l| {
                let mut b = diagram_block();
                b.steps = vec!["only".into()];
                l.blocks.push(b);
            },
            "2 to 12 steps",
        ),
        (
            "empty step",
            |l| {
                let mut b = diagram_block();
                b.text = r#"<svg viewBox="0 0 9 9"><g data-step="2"/></svg>"#.into();
                b.steps = vec!["one".into(), " ".into()];
                l.blocks.push(b);
            },
            "needs a caption",
        ),
        (
            "too many visuals",
            |l| {
                for _ in 0..=LEARNING_MAX_VISUALS {
                    l.blocks.push(diagram_block());
                }
            },
            "at most 6",
        ),
        (
            "unknown kind",
            |l| l.blocks[0].kind = "video".into(),
            "diagram or chart",
        ),
    ];
    for (name, edit, want) in cases {
        let mut l = valid_lesson();
        edit(&mut l);
        let got = err_text(validate(&mut l, &["o"], &[1]));
        if want.is_empty() {
            assert_eq!(got, "", "{name}");
        } else {
            assert!(got.contains(want), "{name}: got {got:?}, want {want:?}");
        }
    }
    let mut l = valid_lesson();
    let got = err_text(validate(&mut l, &["o", "uncovered"], &[1]));
    assert!(got.contains("no check tests"), "{got}");
}

fn check(kind: &str, options: &[&str], answer: &str, rubric: &str) -> LearningCheck {
    LearningCheck {
        id: Uuid::new_v4(),
        lesson_id: Uuid::new_v4(),
        seq: 0,
        objective: String::new(),
        kind: kind.into(),
        prompt: String::new(),
        options: options.iter().map(|o| (*o).to_owned()).collect(),
        answer: answer.into(),
        rubric: rubric.into(),
        explanation: "e".into(),
        sources: vec![],
    }
}

fn attempt(correct: Option<bool>) -> LearningAttempt {
    LearningAttempt {
        id: Uuid::new_v4(),
        check_id: Uuid::new_v4(),
        user_id: Uuid::new_v4(),
        response: vec![],
        correct,
        confidence: 0,
        created_at: Utc::now(),
    }
}

#[test]
fn grade_and_reveal() {
    let mcq = check("mcq", &["a", "b", "c"], "b", "");
    let order = check("order", &["1", "2", "3"], "", "");
    let short = check("short", &[], "m", "r");
    let s = |v: &[&str]| -> Vec<String> { v.iter().map(|x| (*x).to_owned()).collect() };
    assert_eq!(grade_check(&mcq, &s(&["b"])), Some(true), "right mcq");
    assert_eq!(
        grade_check(&mcq, &s(&["b", "a"])),
        Some(false),
        "two choices can't be right"
    );
    assert_eq!(
        grade_check(&order, &s(&["2", "1", "3"])),
        Some(false),
        "wrong order"
    );
    assert_eq!(
        grade_check(&short, &s(&["x"])),
        None,
        "a short answer is the person's to mark"
    );
    let (wrong, right, unmarked) = (attempt(Some(false)), attempt(Some(true)), attempt(None));
    assert!(
        reveal_check(&mcq, &[]).is_none()
            && reveal_check(&mcq, std::slice::from_ref(&wrong)).is_none(),
        "the key must stay hidden before it's earned"
    );
    assert!(
        reveal_check(&mcq, &[wrong.clone(), wrong]).is_some()
            && reveal_check(&mcq, std::slice::from_ref(&right)).is_some(),
        "reveal after two misses or a right answer"
    );
    assert!(
        reveal_check(&short, &[]).is_none() && reveal_check(&short, &[unmarked]).is_some(),
        "a short answer reveals its rubric after an attempt"
    );
    assert_eq!(reveal_check(&order, &[right]).unwrap().answer.len(), 3);
}

#[test]
fn check_options_stable() {
    let k = check("mcq", &["a", "b", "c", "d", "e"], "a", "");
    let first = check_options(&k);
    assert_eq!(
        first.concat(),
        check_options(&k).concat(),
        "options must keep their order between loads"
    );
    assert!(
        first.len() == 5 && k.options[0] == "a",
        "shuffle must not touch the stored order"
    );
}

#[test]
fn lesson_progress_reads_attempts() {
    let (yes, no) = (Some(true), Some(false));
    let (a, b) = (check("mcq", &[], "", ""), check("mcq", &[], "", ""));
    let checks = vec![a.clone(), b.clone()];
    let at =
        |c: &[Option<bool>]| -> Vec<LearningAttempt> { c.iter().map(|v| attempt(*v)).collect() };
    let cases: Vec<(&str, Vec<LearningAttempt>, Vec<LearningAttempt>, &str)> = vec![
        ("untouched", vec![], vec![], "new"),
        ("half", at(&[yes]), vec![], "new"),
        ("solid", at(&[yes]), at(&[yes]), "solid"),
        ("recovered", at(&[no, yes]), at(&[yes]), "complete"),
        ("still wrong", at(&[no]), at(&[yes]), "new"),
        ("unmarked", at(&[None]), at(&[yes]), "new"),
    ];
    for (name, ta, tb, want) in cases {
        let m: HashMap<Uuid, Vec<LearningAttempt>> = [(a.id, ta), (b.id, tb)].into();
        assert_eq!(lesson_progress(&checks, &m), want, "{name}");
    }
}
