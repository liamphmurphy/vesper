//! `workout`: exercises expanded into sets to tick off, each tick starting a rest timer.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::json::{self, Object};
use crate::rich_blocks::RbError;

/// Most sets an exercise expands to, so a typo like `"sets": 300` stays a usable card.
const MAX_SETS: usize = 30;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbWorkout {
    pub title: Option<String>,
    pub rest_seconds: Option<i64>,
    pub exercises: Vec<RbWorkoutExercise>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbWorkoutExercise {
    pub name: String,
    /// One row per set: a count expands to that many copies of the exercise's reps and weight.
    pub sets: Vec<RbWorkoutSet>,
    pub reps: Option<String>,
    pub weight: Option<String>,
    pub rest_seconds: Option<i64>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbWorkoutSet {
    pub reps: Option<String>,
    pub weight: Option<String>,
}

#[uniffi::export]
pub fn parse_rb_workout(source: String) -> Result<RbWorkout, RbError> {
    let obj = json::object(&source, "workout")?;
    let raws = json::objects(&obj, &["exercises"]);
    if raws.is_empty() {
        return Err(RbError::invalid("A workout block needs an exercises list."));
    }
    let exercises: Vec<RbWorkoutExercise> = raws.into_iter().filter_map(exercise).collect();
    if exercises.is_empty() {
        return Err(RbError::invalid(
            "None of this workout block's exercises has a name.",
        ));
    }
    Ok(RbWorkout {
        title: json::string(&obj, &["title"]),
        rest_seconds: json::int(&obj, &["restSeconds", "rest"]).map(|s| s.max(0)),
        exercises,
    })
}

fn exercise(raw: &Object) -> Option<RbWorkoutExercise> {
    let name = json::string(raw, &["name"])?;
    let reps = json::text(raw, &["reps"]).map(|r| dashed(&r));
    let weight = json::text(raw, &["weight"]);
    let mut sets = Vec::new();
    if let Some(list) = raw.get("sets").and_then(Value::as_array) {
        for entry in list.iter().take(MAX_SETS) {
            if let Some(o) = entry.as_object() {
                sets.push(RbWorkoutSet {
                    reps: json::text(o, &["reps"])
                        .map(|r| dashed(&r))
                        .or_else(|| reps.clone()),
                    weight: json::text(o, &["weight"]).or_else(|| weight.clone()),
                });
            } else if let Some(r) = json::value_text(entry) {
                sets.push(RbWorkoutSet {
                    reps: Some(dashed(&r)),
                    weight: weight.clone(),
                });
            }
        }
    }
    if sets.is_empty() {
        let count = json::int(raw, &["sets"])
            .unwrap_or(1)
            .clamp(1, MAX_SETS as i64);
        sets = vec![
            RbWorkoutSet {
                reps: reps.clone(),
                weight: weight.clone(),
            };
            count as usize
        ];
    }
    Some(RbWorkoutExercise {
        name,
        sets,
        reps,
        weight,
        rest_seconds: json::int(raw, &["restSeconds", "rest"]).map(|s| s.max(0)),
        note: json::string(raw, &["note"]),
    })
}

/// "6-8" as "6–8": a hyphen between numbers reads as a range.
fn dashed(reps: &str) -> String {
    static RANGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d)\s*-\s*(\d)").unwrap());
    RANGE.replace_all(reps, "${1}–${2}").into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"{"title":"Upper body A","restSeconds":90,"exercises":[{"name":"Bench press","sets":4,"reps":"6-8","weight":"135 lb","restSeconds":120},{"name":"Pull-ups","sets":3,"reps":"AMRAP"},{"name":"Dumbbell row","sets":[{"reps":"10","weight":"50 lb"},{"reps":"10","weight":"55 lb"},{"reps":"8","weight":"60 lb"}],"note":"Pause at the top."}]}"#;

    fn workout(code: &str) -> Result<RbWorkout, String> {
        parse_rb_workout(code.into()).map_err(|e| e.to_string())
    }

    fn set(reps: Option<&str>, weight: Option<&str>) -> RbWorkoutSet {
        RbWorkoutSet {
            reps: reps.map(Into::into),
            weight: weight.map(Into::into),
        }
    }

    #[test]
    fn expands_sets_from_counts_and_lists() {
        let spec = workout(EXAMPLE).unwrap();
        assert_eq!(spec.title.as_deref(), Some("Upper body A"));
        assert_eq!(spec.rest_seconds, Some(90));
        let counts: Vec<_> = spec.exercises.iter().map(|e| e.sets.len()).collect();
        assert_eq!(counts, [4, 3, 3]);
        assert_eq!(spec.exercises[0].sets[3], set(Some("6–8"), Some("135 lb")));
        let weights: Vec<_> = spec.exercises[2]
            .sets
            .iter()
            .map(|s| s.weight.as_deref())
            .collect();
        assert_eq!(weights, [Some("50 lb"), Some("55 lb"), Some("60 lb")]);
        assert_eq!(spec.exercises[0].rest_seconds, Some(120));
        assert_eq!(spec.exercises[1].rest_seconds, None);
        assert_eq!(spec.exercises[1].sets[0], set(Some("AMRAP"), None));
        assert_eq!(spec.exercises[2].note.as_deref(), Some("Pause at the top."));
    }

    #[test]
    fn defaults_and_errors() {
        let spec = workout(
            r#"{"exercises":[{"name":"Plank","reps":"60 s"},{"sets":3},{"name":"Squat","sets":"5","reps":5}]}"#,
        )
        .unwrap();
        let names: Vec<_> = spec.exercises.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["Plank", "Squat"]);
        let counts: Vec<_> = spec.exercises.iter().map(|e| e.sets.len()).collect();
        assert_eq!(counts, [1, 5]);
        assert_eq!(spec.rest_seconds, None);
        assert_eq!(spec.exercises[1].sets[0], set(Some("5"), None));
        assert_eq!(
            workout(r#"{"title":"x"}"#).unwrap_err(),
            "A workout block needs an exercises list."
        );
        assert_eq!(
            workout(r#"{"exercises":[{"sets":3}]}"#).unwrap_err(),
            "None of this workout block's exercises has a name."
        );
    }

    #[test]
    fn clamps_counts_and_rests() {
        let spec = workout(
            r#"{"rest":-5,"exercises":[{"name":"A","sets":300},{"name":"B","sets":0,"rest":"-1"},{"name":"C","sets":["8","10 - 12",{"weight":"20 kg"},null],"reps":"6","weight":"10 kg"}]}"#,
        )
        .unwrap();
        assert_eq!(spec.rest_seconds, Some(0));
        assert_eq!(spec.exercises[0].sets.len(), 30);
        assert_eq!(spec.exercises[1].sets.len(), 1);
        assert_eq!(spec.exercises[1].rest_seconds, Some(0));
        assert_eq!(
            spec.exercises[2].sets,
            [
                set(Some("8"), Some("10 kg")),
                set(Some("10–12"), Some("10 kg")),
                set(Some("6"), Some("20 kg")),
            ]
        );
    }

    #[test]
    fn dashes_only_ranges_between_numbers() {
        assert_eq!(dashed("6-8"), "6–8");
        assert_eq!(dashed("1-2-3"), "1–2-3");
        assert_eq!(dashed("AMRAP - 2"), "AMRAP - 2");
    }
}
