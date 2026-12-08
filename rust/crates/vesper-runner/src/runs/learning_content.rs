//! Port of `server/internal/runs/learning_content.go`: lessons and their
//! checks as authors submit them, reviewers' verdicts, grading, and the
//! learner's attempts and tutor messages.
//!
//! The diagram and chart checks (Go `CheckLessonDiagram` and
//! `CheckLessonChart`, `visuals.go`) belong to a module ported separately:
//! they join as [`LessonVisualChecker`] on
//! [`Service::learning_visuals`](super::Service). Without one a lesson with a
//! diagram or chart is refused.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::gocompat::{go_quote, null_default};

use super::Service;
use super::chat::{ChatMessageInput, one};
use super::learning::{
    LEARNING_ROLE_AUTHOR, LEARNING_ROLE_REVIEW, lock_course_for_run, parse_outline, studyable_units,
};
use crate::store::learning as ql;
use crate::store::models::{ChatMessage, LearningAttempt, LearningCheck, LearningCourse};

pub(super) const LEARNING_MAX_BLOCKS: usize = 60;
pub(super) const LEARNING_BODY_RUNES: usize = 40000;
pub(super) const LEARNING_MAX_CHECKS: usize = 6;
pub(super) const LEARNING_MAX_VISUALS: usize = 6;
pub(super) const LEARNING_MAX_ALT_RUNES: usize = 300;
pub(super) const LEARNING_MAX_CAPTION_RUNES: usize = 500;
/// How many wrong tries it takes to show the answer.
pub(super) const LEARNING_REVEAL_AFTER: usize = 2;

/// The most captions a step-through diagram has (Go `visualMaxSteps`,
/// `visuals.go`).
pub(super) const VISUAL_MAX_STEPS: usize = 12;

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

/// Checks a lesson's diagrams and charts (Go `CheckLessonDiagram` and
/// `CheckLessonChart`, `visuals.go`). A stand-in until that file is ported:
/// without one a lesson with a diagram or chart is refused. An `Err` is the
/// reason the visual was refused.
pub trait LessonVisualChecker: Send + Sync {
    /// Refuses an SVG that wouldn't draw well in every theme, or isn't
    /// self-contained. `steps` is the number of captions, 0 for a static
    /// diagram.
    fn check_diagram(&self, source: &str, steps: usize) -> Result<(), String>;
    /// Refuses a chart spec that can't be drawn.
    fn check_chart(&self, source: &str) -> Result<(), String>;
}

/// One piece of a lesson body.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LessonBlock {
    /// heading, text (Markdown), code, diagram (SVG) or chart (JSON spec).
    #[serde(default, deserialize_with = "null_default")]
    pub kind: String,
    /// The content: for a diagram its SVG, for a chart its JSON spec.
    #[serde(default, deserialize_with = "null_default")]
    pub text: String,
    /// For code: its language.
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub lang: String,
    /// For text, diagrams and charts: sourced or model_knowledge.
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub provenance: String,
    /// For sourced blocks: the source numbers that support it.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub sources: Vec<i64>,
    /// For diagrams and charts: what it shows, for someone who can't see it.
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub alt: String,
    /// For diagrams and charts: one line on what to notice (Markdown).
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub caption: String,
    /// For a step-through diagram: one caption per step, 2 to 12.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub steps: Vec<String>,
}

/// One knowledge check.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LessonCheckInput {
    /// The objective it tests, exactly as written in the outline.
    #[serde(default, deserialize_with = "null_default")]
    pub objective: String,
    /// mcq, order or short.
    #[serde(default, deserialize_with = "null_default")]
    pub kind: String,
    #[serde(default, deserialize_with = "null_default")]
    pub prompt: String,
    /// mcq: at least 3 choices. order: at least 3 items, in their correct
    /// order.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub options: Vec<String>,
    /// mcq: the text of the one right choice. short: a model answer.
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub answer: String,
    /// short: what a good answer must contain.
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub rubric: String,
    /// Why the answer is right.
    #[serde(default, deserialize_with = "null_default")]
    pub explanation: String,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub sources: Vec<i64>,
}

/// One finished lesson.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LessonSubmission {
    /// The lesson's key from the outline.
    #[serde(default, deserialize_with = "null_default")]
    pub key: String,
    #[serde(
        default,
        skip_serializing_if = "is_zero",
        deserialize_with = "null_default"
    )]
    pub minutes: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub blocks: Vec<LessonBlock>,
    /// At least one per objective, at most 6.
    #[serde(default, deserialize_with = "null_default")]
    pub checks: Vec<LessonCheckInput>,
}

fn cited_known(field: &str, ns: &[i64], sources: &HashSet<i64>) -> Result<(), AppError> {
    for n in ns {
        if !sources.contains(n) {
            return Err(AppError::invalid(field, format!("there's no source {n}")));
        }
    }
    Ok(())
}

fn check_provenance(i: usize, b: &mut LessonBlock, sources: &HashSet<i64>) -> Result<(), AppError> {
    match b.provenance.as_str() {
        "sourced" => {
            if b.sources.is_empty() {
                return Err(AppError::invalid(
                    "blocks",
                    format!(
                        "sourced block {i} cites no sources: cite them, or mark it model_knowledge"
                    ),
                ));
            }
            cited_known("blocks", &b.sources, sources)
        }
        "model_knowledge" => {
            b.sources = Vec::new();
            Ok(())
        }
        _ => Err(AppError::invalid(
            "blocks",
            format!(
                "{} block {i} needs a provenance of sourced or model_knowledge",
                b.kind
            ),
        )),
    }
}

impl LessonSubmission {
    /// Checks a submission against the lesson's `objectives` and the
    /// course's source numbers, tidying it as it goes.
    pub fn validate(
        &mut self,
        objectives: &[String],
        sources: &HashSet<i64>,
        visuals: Option<&dyn LessonVisualChecker>,
    ) -> Result<(), AppError> {
        if self.blocks.is_empty() || self.blocks.len() > LEARNING_MAX_BLOCKS {
            return Err(AppError::invalid(
                "blocks",
                format!("give 1 to {LEARNING_MAX_BLOCKS} blocks"),
            ));
        }
        let mut runes = 0;
        let mut visual_count = 0;
        for i in 0..self.blocks.len() {
            let b = &mut self.blocks[i];
            if b.text.trim().is_empty() {
                return Err(AppError::invalid("blocks", format!("block {i} is empty")));
            }
            match b.kind.as_str() {
                "heading" | "code" => {
                    b.provenance = String::new();
                    b.sources = Vec::new();
                    b.alt = String::new();
                    b.caption = String::new();
                    b.steps = Vec::new();
                    runes += b.text.chars().count();
                }
                "text" => {
                    check_provenance(i, b, sources)?;
                    b.alt = String::new();
                    b.caption = String::new();
                    b.steps = Vec::new();
                    runes += b.text.chars().count();
                }
                "diagram" | "chart" => {
                    visual_count += 1;
                    if visual_count > LEARNING_MAX_VISUALS {
                        return Err(AppError::invalid(
                            "blocks",
                            format!(
                                "at most {LEARNING_MAX_VISUALS} diagrams and charts in a lesson"
                            ),
                        ));
                    }
                    check_provenance(i, b, sources)?;
                    check_visual_block(i, b, visuals)?;
                }
                _ => {
                    return Err(AppError::invalid(
                        "blocks",
                        format!("block {i}: kind must be heading, text, code, diagram or chart"),
                    ));
                }
            }
        }
        if runes > LEARNING_BODY_RUNES {
            return Err(AppError::invalid(
                "blocks",
                format!("the lesson is too long: at most {LEARNING_BODY_RUNES} characters"),
            ));
        }
        if self.checks.is_empty() || self.checks.len() > LEARNING_MAX_CHECKS {
            return Err(AppError::invalid(
                "checks",
                format!("give 1 to {LEARNING_MAX_CHECKS} checks"),
            ));
        }
        let mut covered: HashSet<String> = HashSet::new();
        for i in 0..self.checks.len() {
            let k = &mut self.checks[i];
            k.prompt = k.prompt.trim().to_owned();
            k.answer = k.answer.trim().to_owned();
            k.explanation = k.explanation.trim().to_owned();
            if k.prompt.is_empty() || k.explanation.is_empty() {
                return Err(AppError::invalid(
                    "checks",
                    format!("check {i} needs a prompt and an explanation"),
                ));
            }
            if !objectives.contains(&k.objective) {
                return Err(AppError::invalid(
                    "checks",
                    format!(
                        "check {i}'s objective isn't one of this lesson's, word for word: {}",
                        go_quote(&k.objective)
                    ),
                ));
            }
            covered.insert(k.objective.clone());
            cited_known("checks", &k.sources, sources)?;
            let mut seen: HashSet<String> = HashSet::new();
            for j in 0..k.options.len() {
                k.options[j] = k.options[j].trim().to_owned();
                if k.options[j].is_empty() || seen.contains(&k.options[j]) {
                    return Err(AppError::invalid(
                        "checks",
                        format!("check {i} has an empty or repeated option"),
                    ));
                }
                seen.insert(k.options[j].clone());
            }
            match k.kind.as_str() {
                "mcq" => {
                    if k.options.len() < 3 || !seen.contains(&k.answer) {
                        return Err(AppError::invalid(
                            "checks",
                            format!(
                                "multiple-choice check {i} needs at least 3 options, and answer must be exactly one of them"
                            ),
                        ));
                    }
                }
                "order" => {
                    if k.options.len() < 3 {
                        return Err(AppError::invalid(
                            "checks",
                            format!("ordering check {i} needs at least 3 items"),
                        ));
                    }
                    k.answer = String::new();
                }
                "short" => {
                    k.options = Vec::new();
                    if k.answer.is_empty() || k.rubric.trim().is_empty() {
                        return Err(AppError::invalid(
                            "checks",
                            format!("short-answer check {i} needs a model answer and a rubric"),
                        ));
                    }
                }
                _ => {
                    return Err(AppError::invalid(
                        "checks",
                        format!("check {i}: kind must be mcq, order or short"),
                    ));
                }
            }
        }
        for o in objectives {
            if !covered.contains(o) {
                return Err(AppError::invalid(
                    "checks",
                    format!("no check tests the objective {}", go_quote(o)),
                ));
            }
        }
        Ok(())
    }
}

/// Validates a diagram or chart. It has its own size limit, so a lesson's
/// visuals don't eat into its text.
fn check_visual_block(
    i: usize,
    b: &mut LessonBlock,
    visuals: Option<&dyn LessonVisualChecker>,
) -> Result<(), AppError> {
    b.text = b.text.trim().to_owned();
    b.alt = b.alt.trim().to_owned();
    b.caption = b.caption.trim().to_owned();
    if b.alt.is_empty() {
        return Err(AppError::invalid(
            "blocks",
            format!("{} block {i} needs alt text saying what it shows", b.kind),
        ));
    }
    if b.alt.chars().count() > LEARNING_MAX_ALT_RUNES
        || b.caption.chars().count() > LEARNING_MAX_CAPTION_RUNES
    {
        return Err(AppError::invalid(
            "blocks",
            format!(
                "{} block {i}: alt is at most {LEARNING_MAX_ALT_RUNES} characters and caption {LEARNING_MAX_CAPTION_RUNES}",
                b.kind
            ),
        ));
    }
    let off = || {
        AppError::invalid(
            "blocks",
            format!("{} block {i}: diagrams and charts aren't available", b.kind),
        )
    };
    let result = if b.kind == "chart" {
        b.steps = Vec::new();
        visuals.ok_or_else(off)?.check_chart(&b.text)
    } else {
        let n = b.steps.len();
        if n == 1 || n > VISUAL_MAX_STEPS {
            return Err(AppError::invalid(
                "blocks",
                format!("diagram block {i}: a step-through has 2 to {VISUAL_MAX_STEPS} steps"),
            ));
        }
        for j in 0..b.steps.len() {
            b.steps[j] = b.steps[j].trim().to_owned();
            if b.steps[j].is_empty() || b.steps[j].chars().count() > LEARNING_MAX_ALT_RUNES {
                return Err(AppError::invalid(
                    "blocks",
                    format!(
                        "diagram block {i}: step {} needs a caption of at most {LEARNING_MAX_ALT_RUNES} characters",
                        j + 1
                    ),
                ));
            }
        }
        visuals
            .ok_or_else(off)?
            .check_diagram(&b.text, b.steps.len())
    };
    result.map_err(|e| AppError::invalid("blocks", format!("{} block {i}: {e}", b.kind)))
}

impl Service {
    /// Stores an author's lesson and its checks, replacing what that lesson
    /// had.
    pub async fn submit_course_lesson(
        &self,
        run_id: Uuid,
        mut input: LessonSubmission,
    ) -> Result<(), AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let (c, run) = lock_course_for_run(&mut tx, run_id, LEARNING_ROLE_AUTHOR).await?;
        if c.state != "authoring" {
            return Err(AppError::conflict("this module isn't being written"));
        }
        let l = match ql::get_learning_lesson_by_key(&mut *tx, c.id, &input.key)
            .await
            .map_err(db)?
        {
            Some(l) if l.unit_seq == run.unit_seq => l,
            _ => {
                return Err(AppError::invalid(
                    "key",
                    format!(
                        "{} isn't one of the lessons you were asked to write",
                        go_quote(&input.key)
                    ),
                ));
            }
        };
        if l.status != "pending" && l.status != "written" {
            return Err(AppError::conflict(format!(
                "lesson {} doesn't need writing",
                go_quote(&input.key)
            )));
        }
        let rows = ql::list_learning_sources(&mut *tx, c.id)
            .await
            .map_err(db)?;
        let sources: HashSet<i64> = rows.iter().map(|r| i64::from(r.n)).collect();
        input.validate(&l.objectives, &sources, self.learning_visuals.as_deref())?;
        let body = serde_json::to_value(&input.blocks).map_err(AppError::internal)?;
        let mut minutes = l.minutes;
        if input.minutes > 0 {
            minutes = input.minutes as i32;
        }
        ql::set_learning_lesson_content(&mut *tx, l.id, &body, minutes)
            .await
            .map_err(db)?;
        ql::delete_learning_checks(&mut *tx, l.id)
            .await
            .map_err(db)?;
        for (i, k) in input.checks.iter().enumerate() {
            ql::create_learning_check(
                &mut *tx,
                &ql::CreateLearningCheckParams {
                    lesson_id: l.id,
                    seq: i as i32,
                    objective: k.objective.clone(),
                    kind: k.kind.clone(),
                    prompt: k.prompt.clone(),
                    options: k.options.clone(),
                    answer: k.answer.clone(),
                    rubric: k.rubric.clone(),
                    explanation: k.explanation.clone(),
                    sources: k.sources.iter().map(|n| *n as i32).collect(),
                },
            )
            .await
            .map_err(db)?;
        }
        tx.commit().await.map_err(db)
    }
}

/// A reviewer's verdict on one lesson.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LessonReview {
    #[serde(default, deserialize_with = "null_default")]
    pub key: String,
    /// pass or fail.
    #[serde(default, deserialize_with = "null_default")]
    pub verdict: String,
    /// For fail: exactly what's wrong and where.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub issues: Vec<String>,
}

impl Service {
    /// Applies verdicts. A failed lesson goes back for its one rewrite on
    /// the first pass and is flagged on the second.
    pub async fn submit_course_reviews(
        &self,
        run_id: Uuid,
        reviews: &[LessonReview],
    ) -> Result<(), AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let (c, run) = lock_course_for_run(&mut tx, run_id, LEARNING_ROLE_REVIEW).await?;
        if c.state != "verifying" {
            return Err(AppError::conflict("this module isn't being reviewed"));
        }
        for r in reviews {
            let l = match ql::get_learning_lesson_by_key(&mut *tx, c.id, &r.key)
                .await
                .map_err(db)?
            {
                Some(l) if l.unit_seq == run.unit_seq && l.status == "written" => l,
                _ => {
                    return Err(AppError::invalid(
                        "key",
                        format!("{} isn't awaiting your review", go_quote(&r.key)),
                    ));
                }
            };
            let mut issues: Vec<String> = Vec::new();
            let status = match r.verdict.as_str() {
                "pass" => "verified",
                "fail" => {
                    for i in &r.issues {
                        let i = i.trim();
                        if !i.is_empty() {
                            issues.push(i.to_owned());
                        }
                    }
                    if issues.is_empty() {
                        return Err(AppError::invalid(
                            "issues",
                            format!("a failed lesson needs its issues: {}", go_quote(&r.key)),
                        ));
                    }
                    if c.round > 0 { "flagged" } else { "pending" }
                }
                _ => return Err(AppError::invalid("verdict", "must be pass or fail")),
            };
            ql::set_learning_lesson_status(&mut *tx, l.id, status, &issues)
                .await
                .map_err(db)?;
        }
        tx.commit().await.map_err(db)
    }
}

/// Grades what can be graded without a person: `None` for a short answer.
pub fn grade_check(k: &LearningCheck, response: &[String]) -> Option<bool> {
    match k.kind.as_str() {
        "mcq" => Some(response.len() == 1 && response[0] == k.answer),
        "order" => Some(response == k.options.as_slice()),
        _ => None,
    }
}

/// What a learner sees: shuffled the same way every time, so neither
/// position nor the stored order gives the answer away.
pub fn check_options(k: &LearningCheck) -> Vec<String> {
    let mut out = k.options.clone();
    let key = |o: &str| -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(k.id.to_string().as_bytes());
        h.update(o.as_bytes());
        h.finalize().into()
    };
    out.sort_by_key(|o| key(o));
    out
}

/// The answer side of a check, shown only once it's earned.
#[derive(Clone, Debug, PartialEq)]
pub struct CheckReveal {
    pub answer: Vec<String>,
    pub rubric: String,
    pub explanation: String,
}

/// Returns the answer for this history of attempts, or `None`.
pub fn reveal_check(k: &LearningCheck, attempts: &[LearningAttempt]) -> Option<CheckReveal> {
    let solved = attempts.iter().any(|a| a.correct == Some(true));
    if !solved
        && attempts.len() < LEARNING_REVEAL_AFTER
        && !(k.kind == "short" && !attempts.is_empty())
    {
        return None;
    }
    let answer = if k.kind == "order" {
        k.options.clone()
    } else {
        vec![k.answer.clone()]
    };
    Some(CheckReveal {
        answer,
        rubric: k.rubric.clone(),
        explanation: k.explanation.clone(),
    })
}

/// A recorded attempt and everything that's now shown for it.
#[derive(Clone, Debug)]
pub struct CourseAttempt {
    pub attempt: LearningAttempt,
    pub reveal: Option<CheckReveal>,
}

impl Service {
    /// Records and grades one try at a check, on the server: the browser
    /// never has the key before this.
    pub async fn attempt_check(
        &self,
        ws: Uuid,
        user: Uuid,
        course: Uuid,
        check: Uuid,
        response: &[String],
        confidence: i32,
    ) -> Result<CourseAttempt, AppError> {
        if !(0..=3).contains(&confidence) {
            return Err(AppError::invalid("confidence", "must be between 0 and 3"));
        }
        let joined = response.concat();
        if response.is_empty() || joined.trim().is_empty() {
            return Err(AppError::invalid("response", "give an answer"));
        }
        if joined.chars().count() > 10000 {
            return Err(AppError::invalid("response", "that answer is too long"));
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        let Some(c) = ql::get_learning_course(&mut *tx, course, ws, user)
            .await
            .map_err(db)?
        else {
            return Err(AppError::not_found());
        };
        let Some(k) = ql::get_learning_check(&mut *tx, check, course)
            .await
            .map_err(db)?
        else {
            return Err(AppError::not_found());
        };
        let unit = one(ql::learning_check_unit(&mut *tx, k.id, course).await)?;
        if !studyable(&c, unit)? {
            return Err(AppError::conflict("this lesson isn't ready yet"));
        }
        let attempt = one(ql::create_learning_attempt(
            &mut *tx,
            &ql::CreateLearningAttemptParams {
                check_id: k.id,
                user_id: user,
                response: response.to_vec(),
                correct: grade_check(&k, response),
                confidence: confidence as i16,
            },
        )
        .await)?;
        let reveal = reveal_for(&mut tx, &c, &k, user).await?;
        tx.commit().await.map_err(db)?;
        self.plan_next_part_near(ws, user, course, unit).await;
        Ok(CourseAttempt { attempt, reveal })
    }
}

/// Reports whether a unit's lessons can be studied yet.
fn studyable(c: &LearningCourse, unit: i32) -> Result<bool, AppError> {
    if c.outline.is_none() {
        return Ok(false);
    }
    let o = parse_outline(c)?;
    Ok(unit >= 0 && (unit as usize) < studyable_units(c, &o))
}

async fn reveal_for(
    conn: &mut PgConnection,
    c: &LearningCourse,
    k: &LearningCheck,
    user: Uuid,
) -> Result<Option<CheckReveal>, AppError> {
    let mut all = ql::list_learning_attempts(&mut *conn, c.id, user)
        .await
        .map_err(db)?;
    all.retain(|a| a.check_id == k.id);
    Ok(reveal_check(k, &all))
}

impl Service {
    /// Records the person's own verdict against the rubric.
    pub async fn grade_short_answer(
        &self,
        ws: Uuid,
        user: Uuid,
        course: Uuid,
        attempt: Uuid,
        correct: bool,
    ) -> Result<(), AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        if ql::get_learning_course(&mut *tx, course, ws, user)
            .await
            .map_err(db)?
            .is_none()
        {
            return Err(AppError::not_found());
        }
        let Some(a) = ql::lock_learning_attempt(&mut *tx, attempt, user, course)
            .await
            .map_err(db)?
        else {
            return Err(AppError::not_found());
        };
        if a.correct.is_some() {
            return Err(AppError::conflict("this answer has already been marked"));
        }
        ql::set_learning_attempt_correct(&mut *tx, a.id, Some(correct))
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)
    }

    /// Notes which lesson the person is on and asks the tutor.
    pub async fn post_tutor_message(
        &self,
        ws: Uuid,
        user: Uuid,
        course: Uuid,
        lesson: &str,
        body: &str,
    ) -> Result<ChatMessage, AppError> {
        let Some(c) = ql::get_learning_course(&self.pool, course, ws, user)
            .await
            .map_err(db)?
        else {
            return Err(AppError::not_found());
        };
        let Some(l) = ql::get_learning_lesson_by_key(&self.pool, course, lesson)
            .await
            .map_err(db)?
        else {
            return Err(AppError::invalid(
                "lesson",
                format!("there's no lesson {}", go_quote(lesson)),
            ));
        };
        if !studyable(&c, l.unit_seq)? {
            return Err(AppError::conflict(
                "the tutor starts once this lesson is ready",
            ));
        }
        ql::set_learning_current_lesson(&self.pool, course, lesson)
            .await
            .map_err(db)?;
        self.post_chat_message(
            ws,
            user,
            c.chat_id,
            ChatMessageInput {
                body: body.to_owned(),
                ..ChatMessageInput::default()
            },
        )
        .await
    }
}

/// Reads one lesson's state from its checks' attempts: "complete" once each
/// has been right at some point, "solid" if each was right first try.
pub fn lesson_progress(
    checks: &[LearningCheck],
    attempts: &HashMap<Uuid, Vec<LearningAttempt>>,
) -> &'static str {
    if checks.is_empty() {
        return "new";
    }
    let (mut complete, mut solid) = (true, true);
    for k in checks {
        let graded: Vec<&LearningAttempt> = attempts
            .get(&k.id)
            .map(|v| v.iter().filter(|a| a.correct.is_some()).collect())
            .unwrap_or_default();
        if !graded.iter().any(|a| a.correct == Some(true)) {
            complete = false;
        }
        if graded.is_empty() || graded[0].correct != Some(true) {
            solid = false;
        }
    }
    match (complete, solid) {
        (true, true) => "solid",
        (true, false) => "complete",
        _ => "new",
    }
}

/// The checker held by a [`Service`] (see [`LessonVisualChecker`]).
pub type LearningVisuals = Arc<dyn LessonVisualChecker>;
