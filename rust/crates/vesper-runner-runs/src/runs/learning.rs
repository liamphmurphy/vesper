//! Guided Learning. A person
//! gives a topic, one run drafts an outline for them to approve, then Vesper
//! runs research, authoring and an independent review per unit. Vesper does
//! the coordinating, as for deep research, so limits hold and a build can
//! always be stopped.
//!
//! The `jsonschema` descriptions for the MCP tool schemas the agent sees
//! belong to the tool surface, so only the wire shape (`serde`) is kept here.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{
    Budget, Fallback, HARNESS_CLAUDE_CODE, OPTION_WEB_SEARCH, Resolved,
};
use vesper_harness::gocompat::{go_quote, null_default};

use super::chat::{ChatCaps, ChatInput, chat_spec, first_line, lock_chat, one};
use super::learning_parts::{drop_part, part_title};
use super::learning_prompts::{learning_instructions, learning_scope_prompt};
use super::research::{
    RESEARCH_KIND_COURSE, RESEARCH_PARALLEL, ResearchInput, ResearchQuestion, assistant_spec,
    cancel_research_runs, create_research_runs,
};
use super::{Service, event};
use crate::agents::Agent;
use crate::store::chat as qc;
use crate::store::learning as ql;
use crate::store::models::{ChatSession, LearningCourse};
use crate::store::research as qr;
use crate::store::runner;
use crate::store::runs as q;

/// The purpose of a course's scoping, authoring and review runs.
pub const PURPOSE_LEARNING: &str = "learning";

pub(super) const LEARNING_ROLE_SCOPE: &str = "scope";
pub(super) const LEARNING_ROLE_AUTHOR: &str = "author";
pub(super) const LEARNING_ROLE_REVIEW: &str = "review";

/// Caps per part: a module built in parts has these for each one.
pub(super) const LEARNING_MAX_UNITS: usize = 5;
pub(super) const LEARNING_MAX_LESSONS: usize = 20;
pub(super) const LEARNING_MAX_OBJECTIVES: usize = 4;
pub(super) const LEARNING_MAX_GLOSSARY: usize = 60;

/// A module longer than this many minutes is built in parts, each outlined
/// when the learner gets near it.
pub(super) const LEARNING_PART_MINUTES: i32 = 480;
pub(super) const LEARNING_MIN_PARTS: usize = 2;
pub(super) const LEARNING_MAX_PARTS: usize = 6;

static LEARNING_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
    // The pattern is a literal that compiles.
    #[allow(clippy::expect_used)]
    Regex::new(r"^[a-z0-9][a-z0-9-]{0,63}$").expect("learning key pattern")
});

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// The module's shape: what gets approved before research. A module built in
/// parts plans every part up front, and its units grow by one part at a
/// time: each unit belongs to a part, and a later part's come last.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CourseOutline {
    /// What the module covers and who it's for, in one or two sentences.
    #[serde(default, deserialize_with = "null_default")]
    pub summary: String,
    /// The module's key terms, so every unit uses them the same way.
    #[serde(default, deserialize_with = "null_default")]
    pub glossary: Vec<CourseTerm>,
    /// Only when the task asks for parts: every part, in teaching order.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub parts: Vec<CoursePart>,
    /// At most 5 units, in teaching order. In a module built in parts, only
    /// the part being outlined.
    #[serde(default, deserialize_with = "null_default")]
    pub units: Vec<CourseUnit>,
}

/// One part of a module built in parts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CoursePart {
    #[serde(default, deserialize_with = "null_default")]
    pub title: String,
    /// What this part covers, in a sentence or two.
    #[serde(default, deserialize_with = "null_default")]
    pub summary: String,
    /// About how many minutes of study it is.
    #[serde(default, deserialize_with = "null_default")]
    pub minutes: i64,
}

/// One glossary entry.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CourseTerm {
    #[serde(default, deserialize_with = "null_default")]
    pub term: String,
    #[serde(default, deserialize_with = "null_default")]
    pub definition: String,
}

/// A group of lessons and the question researched for them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CourseUnit {
    /// Left unset by the model: Vesper sets it.
    #[serde(
        default,
        skip_serializing_if = "is_zero_i32",
        deserialize_with = "null_default"
    )]
    pub part: i32,
    /// Short unit title, unique in the module.
    #[serde(default, deserialize_with = "null_default")]
    pub title: String,
    /// What a web researcher should find out to ground this unit.
    #[serde(default, deserialize_with = "null_default")]
    pub question: String,
    #[serde(default, deserialize_with = "null_default")]
    pub lessons: Vec<CourseLesson>,
}

/// One concept in the prerequisite graph.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CourseLesson {
    /// Lowercase slug, unique in the module, e.g. `row-versions`.
    #[serde(default, deserialize_with = "null_default")]
    pub key: String,
    #[serde(default, deserialize_with = "null_default")]
    pub title: String,
    /// 1 to 4 things the learner will be able to do, each checkable by a
    /// question.
    #[serde(default, deserialize_with = "null_default")]
    pub objectives: Vec<String>,
    /// Keys of lessons this one directly depends on; each must come earlier.
    #[serde(default, deserialize_with = "null_default")]
    pub prereqs: Vec<String>,
    /// Estimated minutes to study it.
    #[serde(default, deserialize_with = "null_default")]
    pub minutes: i64,
    /// Left unset by the model: the person marks lessons they already know.
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "null_default"
    )]
    pub known: bool,
}

/// The lesson with `key` in `units`, if any.
pub(super) fn find_lesson<'a>(units: &'a [CourseUnit], key: &str) -> Option<&'a CourseLesson> {
    units
        .iter()
        .flat_map(|u| u.lessons.iter())
        .find(|l| l.key == key)
}

impl CourseOutline {
    /// The soundness check for an outline, from a model or a person's edit.
    /// Requiring each prerequisite to come earlier also rules out cycles.
    pub fn validate(&mut self) -> Result<(), AppError> {
        self.summary = self.summary.trim().to_owned();
        if self.summary.is_empty() {
            return Err(AppError::invalid("summary", "required"));
        }
        let part_count = self.part_count();
        if self.glossary.len() > LEARNING_MAX_GLOSSARY * part_count {
            return Err(AppError::invalid(
                "glossary",
                format!("at most {LEARNING_MAX_GLOSSARY} terms"),
            ));
        }
        if !self.parts.is_empty()
            && (self.parts.len() < LEARNING_MIN_PARTS || self.parts.len() > LEARNING_MAX_PARTS)
        {
            return Err(AppError::invalid(
                "parts",
                format!("give {LEARNING_MIN_PARTS} to {LEARNING_MAX_PARTS} parts"),
            ));
        }
        for p in &mut self.parts {
            p.title = p.title.trim().to_owned();
            p.summary = p.summary.trim().to_owned();
            if p.title.is_empty() || p.title.chars().count() > 120 || p.minutes <= 0 {
                return Err(AppError::invalid(
                    "parts",
                    "each part needs a title of up to 120 characters and its minutes",
                ));
            }
        }
        if self.units.is_empty() {
            return Err(AppError::invalid(
                "units",
                format!("give 1 to {LEARNING_MAX_UNITS} units"),
            ));
        }
        let mut units: BTreeMap<i32, usize> = BTreeMap::new();
        let mut lessons: BTreeMap<i32, usize> = BTreeMap::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut titles: std::collections::HashSet<String> = std::collections::HashSet::new();
        for i in 0..self.units.len() {
            let prev_part = if i > 0 {
                Some(self.units[i - 1].part)
            } else {
                None
            };
            let u = &mut self.units[i];
            if u.part < 0 || u.part as usize >= part_count || prev_part.is_some_and(|p| u.part < p)
            {
                return Err(AppError::invalid(
                    "units",
                    format!("unit {} is in the wrong part", go_quote(&u.title)),
                ));
            }
            let n = units.entry(u.part).or_insert(0);
            *n += 1;
            if *n > LEARNING_MAX_UNITS {
                return Err(AppError::invalid(
                    "units",
                    format!("give 1 to {LEARNING_MAX_UNITS} units"),
                ));
            }
            u.title = u.title.trim().to_owned();
            u.question = u.question.trim().to_owned();
            if u.title.is_empty() || u.title.chars().count() > 80 || titles.contains(&u.title) {
                return Err(AppError::invalid(
                    "units",
                    format!(
                        "each unit needs a unique title of up to 80 characters: {}",
                        go_quote(&u.title)
                    ),
                ));
            }
            titles.insert(u.title.clone());
            if u.question.is_empty() || u.question.chars().count() > 2000 {
                return Err(AppError::invalid(
                    "units",
                    format!(
                        "unit {} needs a research question of up to 2000 characters",
                        go_quote(&u.title)
                    ),
                ));
            }
            if u.lessons.is_empty() {
                return Err(AppError::invalid(
                    "units",
                    format!("unit {} has no lessons", go_quote(&u.title)),
                ));
            }
            let unit_part = u.part;
            for j in 0..self.units[i].lessons.len() {
                let l = &mut self.units[i].lessons[j];
                l.title = l.title.trim().to_owned();
                if !LEARNING_KEY_RE.is_match(&l.key) {
                    return Err(AppError::invalid(
                        "lessons",
                        format!(
                            "{} isn't a valid key: use a lowercase slug",
                            go_quote(&l.key)
                        ),
                    ));
                }
                if seen.contains(&l.key) {
                    return Err(AppError::invalid(
                        "lessons",
                        format!("the key {} is used twice", go_quote(&l.key)),
                    ));
                }
                if l.title.is_empty() || l.title.chars().count() > 120 {
                    return Err(AppError::invalid(
                        "lessons",
                        format!(
                            "lesson {} needs a title of up to 120 characters",
                            go_quote(&l.key)
                        ),
                    ));
                }
                if l.objectives.is_empty() || l.objectives.len() > LEARNING_MAX_OBJECTIVES {
                    return Err(AppError::invalid(
                        "lessons",
                        format!(
                            "lesson {} needs 1 to {LEARNING_MAX_OBJECTIVES} objectives",
                            go_quote(&l.key)
                        ),
                    ));
                }
                for k in 0..l.objectives.len() {
                    l.objectives[k] = l.objectives[k].trim().to_owned();
                    if l.objectives[k].is_empty() {
                        return Err(AppError::invalid(
                            "lessons",
                            format!("lesson {} has an empty objective", go_quote(&l.key)),
                        ));
                    }
                }
                if l.minutes <= 0 {
                    l.minutes = 10;
                }
                let (key, title, prereqs) = (l.key.clone(), l.title.clone(), l.prereqs.clone());
                for p in &prereqs {
                    if *p == key {
                        return Err(AppError::invalid(
                            "lessons",
                            format!("lesson {} can't depend on itself", go_quote(&key)),
                        ));
                    }
                    if !seen.contains(p) {
                        if self.has_lesson(p) {
                            return Err(AppError::invalid(
                                "order",
                                format!(
                                    "{} can't come before {}: it depends on it",
                                    go_quote(&title),
                                    go_quote(&self.lesson_title(p))
                                ),
                            ));
                        }
                        return Err(AppError::invalid(
                            "lessons",
                            format!(
                                "lesson {} depends on {}, which isn't in the outline",
                                go_quote(&key),
                                go_quote(p)
                            ),
                        ));
                    }
                }
                seen.insert(key);
                *lessons.entry(unit_part).or_insert(0) += 1;
            }
        }
        for n in lessons.values() {
            if *n > LEARNING_MAX_LESSONS {
                return Err(AppError::invalid(
                    "lessons",
                    format!("at most {LEARNING_MAX_LESSONS} lessons, not {n}"),
                ));
            }
        }
        Ok(())
    }

    /// How many parts the module has: one unless it's built in parts.
    pub(super) fn part_count(&self) -> usize {
        self.parts.len().max(1)
    }

    /// The index of the first unit in `part` or later: where that part's
    /// units start, or the end if it has none yet.
    pub(super) fn first_unit(&self, part: i32) -> usize {
        self.units
            .iter()
            .position(|u| u.part >= part)
            .unwrap_or(self.units.len())
    }

    pub(super) fn find(&self, key: &str) -> Option<&CourseLesson> {
        find_lesson(&self.units, key)
    }

    fn has_lesson(&self, key: &str) -> bool {
        self.find(key).is_some()
    }

    fn lesson_title(&self, key: &str) -> String {
        self.find(key)
            .map_or_else(|| key.to_owned(), |l| l.title.clone())
    }

    /// The indexes of a part's units with something left to teach; research
    /// task seq `i` belongs to `active_units(part)[i]`.
    pub(super) fn active_units(&self, part: i32) -> Vec<usize> {
        self.units
            .iter()
            .enumerate()
            .filter(|(_, u)| u.part == part && u.lessons.iter().any(|l| !l.known))
            .map(|(i, _)| i)
            .collect()
    }

    /// Rearranges a part of the outline; earlier parts stay as they are.
    /// Nothing new can come in through an edit: only units and lessons the
    /// part already has.
    pub fn apply(&self, e: &OutlineEdit, part: i32) -> Result<CourseOutline, AppError> {
        let from = self.first_unit(part);
        let mut out = CourseOutline {
            summary: self.summary.clone(),
            glossary: self.glossary.clone(),
            parts: self.parts.clone(),
            units: self.units[..from].to_vec(),
        };
        let current = &self.units[from..];
        for eu in &e.units {
            let Some(i) = current.iter().position(|u| u.title == eu.title) else {
                return Err(AppError::invalid(
                    "units",
                    format!("there's no unit called {}", go_quote(&eu.title)),
                ));
            };
            if eu.lessons.is_empty() {
                continue;
            }
            let mut u = CourseUnit {
                part,
                title: current[i].title.clone(),
                question: current[i].question.clone(),
                lessons: Vec::new(),
            };
            for key in &eu.lessons {
                let Some(l) = find_lesson(current, key) else {
                    return Err(AppError::invalid(
                        "units",
                        format!("there's no lesson {}", go_quote(key)),
                    ));
                };
                let mut next = l.clone();
                next.known = e.known.contains(key);
                u.lessons.push(next);
            }
            out.units.push(u);
        }
        for key in &e.known {
            if find_lesson(&out.units[from..], key).is_none() {
                return Err(AppError::invalid(
                    "known",
                    format!("there's no lesson {}", go_quote(key)),
                ));
            }
        }
        out.validate()?;
        Ok(out)
    }
}

/// How many of the outline's units can be studied: every unit of a ready
/// module, and while a later part is built, those before it.
pub fn studyable_units(c: &LearningCourse, o: &CourseOutline) -> usize {
    if c.state == "ready" {
        return o.units.len();
    }
    if c.part == 0 {
        return 0;
    }
    o.first_unit(c.part)
}

/// The person's arrangement of an outline: which lessons remain, in which
/// units and order, and which they already know.
#[derive(Clone, Debug, Default)]
pub struct OutlineEdit {
    pub units: Vec<OutlineEditUnit>,
    pub known: Vec<String>,
}

/// Names an existing unit and its lessons' keys, in order.
#[derive(Clone, Debug, Default)]
pub struct OutlineEditUnit {
    pub title: String,
    pub lessons: Vec<String>,
}

/// Freezes what a course run may do: nothing in the workspace, no memory,
/// and no web except a Claude Code reviewer opening the course's own sources
/// (`check_tool` holds it to them; Codex can't be restricted that way).
pub fn learning_spec(
    base: &Resolved,
    harness: &str,
    model: &str,
    effort: &str,
    role: &str,
    minutes: i64,
) -> Resolved {
    let mut base = base.clone();
    base.harness = harness.to_owned();
    base.model = model.to_owned();
    let mut r = chat_spec(&base, &ChatCaps::default());
    r.fallbacks = Vec::<Fallback>::new();
    r.repository = None;
    r.memory.enabled = false;
    r.max_concurrency = RESEARCH_PARALLEL;
    r.budget = Budget {
        max_runtime: format!("{minutes}m"),
        max_turns: 4,
    };
    r.instructions = learning_instructions(role);
    if !(role == LEARNING_ROLE_REVIEW && harness == HARNESS_CLAUDE_CODE) {
        r.harness_options.remove(OPTION_WEB_SEARCH);
    }
    if !effort.is_empty() {
        r.harness_options
            .insert("effort".to_owned(), effort.to_owned());
    }
    r
}

/// Starts a module.
#[derive(Clone, Debug, Default)]
pub struct CourseInput {
    pub topic: String,
    pub goal: String,
    pub level: String,
    pub minutes_budget: i64,
    pub persona_id: Option<Uuid>,
    pub harness: String,
    pub model: String,
    pub effort: String,
    /// The person's chat the module was started from, which shows its card.
    /// Not the tutor chat, which `start_course` creates.
    pub origin_chat_id: Option<Uuid>,
    /// The turn in that chat that started it, whose reply the card sits under.
    pub origin_run_id: Option<Uuid>,
}

impl CourseInput {
    fn validate(&mut self) -> Result<(), AppError> {
        self.topic = self.topic.trim().to_owned();
        self.goal = self.goal.trim().to_owned();
        if self.topic.is_empty() || self.topic.chars().count() > 200 {
            return Err(AppError::invalid(
                "topic",
                "give a topic of up to 200 characters",
            ));
        }
        if self.goal.chars().count() > 1000 {
            return Err(AppError::invalid(
                "goal",
                "keep the goal to 1000 characters",
            ));
        }
        if !["new", "some", "experienced"].contains(&self.level.as_str()) {
            return Err(AppError::invalid(
                "level",
                "must be new, some or experienced",
            ));
        }
        if self.minutes_budget < 15 || self.minutes_budget > 1200 {
            return Err(AppError::invalid(
                "minutes_budget",
                "must be between 15 and 1200",
            ));
        }
        Ok(())
    }
}

/// What queuing a course's runs needs.
pub(super) struct LearningEnv {
    pub(super) chat: ChatSession,
    pub(super) agent: Agent,
    pub(super) base: Resolved,
}

pub(super) async fn load_learning_env(
    conn: &mut PgConnection,
    c: &LearningCourse,
) -> Result<LearningEnv, AppError> {
    let chat = one(qc::get_chat_session(&mut *conn, c.chat_id, c.workspace_id).await)?;
    let (agent, base) = assistant_spec(conn, c.workspace_id).await?;
    Ok(LearningEnv { chat, agent, base })
}

impl LearningEnv {
    /// Queues one run of `role` for the course, with its first turn.
    pub(super) async fn queue(
        &self,
        conn: &mut PgConnection,
        c: &LearningCourse,
        role: &str,
        round: i32,
        unit: i32,
        prompt: &str,
    ) -> Result<(), AppError> {
        let spec = learning_spec(
            &self.base,
            &self.chat.harness,
            &self.chat.model,
            &self.chat.effort,
            role,
            i64::from(c.max_minutes),
        );
        spec.validate()
            .map_err(|e| AppError::invalid("harness", e.to_string()))?;
        let raw = serde_json::to_value(&spec).map_err(AppError::internal)?;
        let run = one(q::create_run(
            &mut *conn,
            &q::CreateRunParams {
                workspace_id: c.workspace_id,
                agent_id: self.agent.id,
                mode: "managed".to_owned(),
                state: "queued".to_owned(),
                resolved_spec: raw,
                definition_version_id: self.agent.current_definition_version_id,
                harness: spec.harness.clone(),
                model: spec.model.clone(),
                purpose: PURPOSE_LEARNING.to_owned(),
            },
        )
        .await)?;
        runner::set_run_dispatcher(&mut *conn, run.id, Some(c.user_id))
            .await
            .map_err(db)?;
        one(q::start_turn(&mut *conn, run.id, "start", prompt, None).await)?;
        ql::create_learning_run(
            &mut *conn,
            &ql::CreateLearningRunParams {
                run_id: run.id,
                course_id: c.id,
                role: role.to_owned(),
                round,
                unit_seq: unit,
                part: c.part,
            },
        )
        .await
        .map_err(db)?;
        event(
            conn,
            run.id,
            "lifecycle",
            json!({"state": "queued", "purpose": PURPOSE_LEARNING, "course_id": c.id}),
        )
        .await
        .map_err(db)
    }
}

impl Service {
    /// Creates the module, its hidden tutor chat and the scoping run.
    pub async fn start_course(
        &self,
        ws: Uuid,
        user: Uuid,
        mut input: CourseInput,
    ) -> Result<LearningCourse, AppError> {
        input.validate()?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        let (chat, _) = self
            .start_chat_with_message(
                &mut tx,
                ws,
                user,
                ChatInput {
                    title: format!("Tutor: {}", first_line(&input.topic, 80)),
                    harness: input.harness.clone(),
                    model: input.model.clone(),
                    effort: input.effort.clone(),
                    persona_id: input.persona_id,
                    hidden: true,
                    no_repo: true,
                    ..ChatInput::default()
                },
            )
            .await?;
        let c = one(ql::create_learning_course(
            &mut *tx,
            &ql::CreateLearningCourseParams {
                workspace_id: ws,
                user_id: user,
                chat_id: chat.id,
                topic: input.topic.clone(),
                goal: input.goal.clone(),
                level: input.level.clone(),
                minutes_budget: input.minutes_budget as i32,
                origin_chat_id: input.origin_chat_id,
                origin_run_id: input.origin_run_id,
            },
        )
        .await)?;
        let e = load_learning_env(&mut tx, &c).await?;
        e.queue(
            &mut tx,
            &c,
            LEARNING_ROLE_SCOPE,
            0,
            0,
            &learning_scope_prompt(&c),
        )
        .await?;
        tx.commit().await.map_err(db)?;
        Ok(c)
    }
}

/// Takes the chat then the course, the order every path uses.
pub(super) async fn lock_owned_course(
    conn: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    id: Uuid,
) -> Result<LearningCourse, AppError> {
    let Some(c) = ql::get_learning_course(&mut *conn, id, ws, user)
        .await
        .map_err(db)?
    else {
        return Err(AppError::not_found());
    };
    lock_chat(conn, ws, user, c.chat_id).await?;
    one(ql::lock_learning_course(&mut *conn, id).await)
}

pub(super) fn parse_outline(c: &LearningCourse) -> Result<CourseOutline, AppError> {
    match &c.outline {
        None => Err(AppError::conflict("this module has no outline yet")),
        Some(v) => serde_json::from_value(v.clone()).map_err(AppError::internal),
    }
}

impl Service {
    /// Stores a scoping run's outline. The run may call it again after a
    /// refusal; the advance moves on once the run ends. Returns how many
    /// lessons it has.
    pub async fn submit_course_outline(
        &self,
        run_id: Uuid,
        mut o: CourseOutline,
    ) -> Result<usize, AppError> {
        let mut total = 0;
        for u in &mut o.units {
            for l in &mut u.lessons {
                l.known = false;
                total += 1;
            }
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        let (c, _) = lock_course_for_run(&mut tx, run_id, LEARNING_ROLE_SCOPE).await?;
        if c.state != "scoping" {
            return Err(AppError::conflict("this module is past scoping"));
        }
        let merged = merge_part_outline(&c, o)?;
        let raw = serde_json::to_value(&merged).map_err(AppError::internal)?;
        one(ql::set_learning_course_outline(&mut *tx, c.id, &raw).await)?;
        tx.commit().await.map_err(db)?;
        Ok(total)
    }
}

/// The course's outline with a scoping run's submission in it: the whole
/// outline for the first part, or the next part's units added to what's
/// been built.
pub(super) fn merge_part_outline(
    c: &LearningCourse,
    mut o: CourseOutline,
) -> Result<CourseOutline, AppError> {
    let part = c.part;
    for u in &mut o.units {
        u.part = part;
    }
    if part == 0 {
        if c.minutes_budget <= LEARNING_PART_MINUTES {
            o.parts = Vec::new();
        } else if o.parts.len() < LEARNING_MIN_PARTS {
            return Err(AppError::invalid(
                "parts",
                format!(
                    "this module is too long to build at once: plan it as {LEARNING_MIN_PARTS} to {LEARNING_MAX_PARTS} parts in parts, and give units for the first part only"
                ),
            ));
        }
        o.validate()?;
        return Ok(o);
    }
    if o.glossary.len() > LEARNING_MAX_GLOSSARY {
        return Err(AppError::invalid(
            "glossary",
            format!("at most {LEARNING_MAX_GLOSSARY} terms"),
        ));
    }
    let prev = parse_outline(c)?;
    let mut merged = CourseOutline {
        summary: prev.summary.clone(),
        parts: prev.parts.clone(),
        glossary: prev.glossary.clone(),
        units: prev.units[..prev.first_unit(part)].to_vec(),
    };
    for t in &o.glossary {
        // strings.EqualFold is Unicode simple folding; lowercase compares
        // the same for the terms a model writes.
        let known = merged
            .glossary
            .iter()
            .any(|g| g.term.trim().to_lowercase() == t.term.trim().to_lowercase());
        if !known {
            merged.glossary.push(t.clone());
        }
    }
    let none = o.units.is_empty();
    merged.units.extend(o.units);
    if none {
        return Err(AppError::invalid(
            "units",
            format!("give 1 to {LEARNING_MAX_UNITS} units for this part"),
        ));
    }
    merged.validate()?;
    Ok(merged)
}

pub(super) async fn lock_course_for_run(
    conn: &mut PgConnection,
    run_id: Uuid,
    role: &str,
) -> Result<(LearningCourse, crate::store::models::LearningRun), AppError> {
    let Some(r) = ql::get_learning_run(&mut *conn, run_id).await.map_err(db)? else {
        return Err(AppError::conflict("this tool only works in a course run"));
    };
    if r.role != role {
        return Err(AppError::conflict(format!(
            "this tool isn't for a {} run",
            r.role
        )));
    }
    let c = one(ql::lock_learning_course(&mut *conn, r.course_id).await)?;
    Ok((c, r))
}

impl Service {
    /// Applies the person's arrangement of an outline awaiting approval.
    pub async fn edit_course_outline(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        e: &OutlineEdit,
    ) -> Result<LearningCourse, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let c = lock_owned_course(&mut tx, ws, user, id).await?;
        if c.state != "outline_ready" {
            return Err(AppError::conflict(
                "the outline can only change before it's approved",
            ));
        }
        let o = parse_outline(&c)?;
        let next = o.apply(e, c.part)?;
        let raw = serde_json::to_value(&next).map_err(AppError::internal)?;
        let c = one(ql::set_learning_course_outline(&mut *tx, c.id, &raw).await)?;
        tx.commit().await.map_err(db)?;
        Ok(c)
    }

    /// Freezes the outline into lessons and starts its researchers.
    pub async fn approve_course(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        max_sources: i64,
        max_minutes: i64,
        max_cost_usd: Option<f64>,
    ) -> Result<LearningCourse, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let c = lock_owned_course(&mut tx, ws, user, id).await?;
        if c.state != "outline_ready" {
            return Err(AppError::conflict("this module isn't waiting for approval"));
        }
        let o = parse_outline(&c)?;
        let active = o.active_units(c.part);
        if active.is_empty() {
            return Err(AppError::invalid(
                "known",
                "you've marked every lesson as known: leave at least one to learn",
            ));
        }
        let mut input = ResearchInput {
            title: part_title(&c.topic, &o, c.part),
            max_sources,
            max_minutes,
            max_cost_usd,
            ..ResearchInput::default()
        };
        for i in &active {
            input.questions.push(ResearchQuestion {
                label: o.units[*i].title.clone(),
                question: o.units[*i].question.clone(),
            });
        }
        input.validate()?;
        let mut seq = ql::next_learning_lesson_seq(&mut *tx, c.id)
            .await
            .map_err(db)?;
        for (i, u) in o.units.iter().enumerate() {
            if u.part != c.part {
                continue;
            }
            for l in &u.lessons {
                let status = if l.known { "known" } else { "pending" };
                ql::create_learning_lesson(
                    &mut *tx,
                    &ql::CreateLearningLessonParams {
                        course_id: c.id,
                        seq,
                        unit_seq: i as i32,
                        key: l.key.clone(),
                        title: l.title.clone(),
                        objectives: l.objectives.clone(),
                        prereqs: l.prereqs.clone(),
                        minutes: l.minutes as i32,
                        status: status.to_owned(),
                    },
                )
                .await
                .map_err(db)?;
                seq += 1;
            }
        }
        let chat = one(qc::get_chat_session(&mut *tx, c.chat_id, ws).await)?;
        let job =
            create_research_runs(&mut tx, ws, user, &chat, None, RESEARCH_KIND_COURSE, &input)
                .await?;
        ql::set_learning_course_limits(
            &mut *tx,
            &ql::SetLearningCourseLimitsParams {
                id: c.id,
                max_sources: max_sources as i32,
                max_minutes: max_minutes as i32,
                max_cost_micros: job.max_cost_micros,
                research_job_id: Some(job.id),
            },
        )
        .await
        .map_err(db)?;
        let c = one(ql::set_learning_course_state(&mut *tx, c.id, "researching", "", 0).await)?;
        tx.commit().await.map_err(db)?;
        Ok(c)
    }
}

/// Cancels the course's own live runs (scoping, authoring and review).
pub(super) async fn cancel_learning_runs(
    conn: &mut PgConnection,
    c: &LearningCourse,
    reason: &str,
) -> Result<(), AppError> {
    let rows = ql::list_learning_runs(&mut *conn, c.id).await.map_err(db)?;
    let runs: Vec<(Uuid, String)> = rows.into_iter().map(|r| (r.run_id, r.run_state)).collect();
    cancel_research_runs(conn, &runs, reason).await
}

/// Cancels everything a course has running. Callers hold its lock.
async fn halt_course(
    conn: &mut PgConnection,
    c: &LearningCourse,
    reason: &str,
) -> Result<(), AppError> {
    cancel_learning_runs(conn, c, reason).await?;
    let Some(job_id) = c.research_job_id else {
        return Ok(());
    };
    let job = one(qr::lock_research_job(&mut *conn, job_id).await)?;
    let tasks = qr::list_research_tasks(&mut *conn, job.id)
        .await
        .map_err(db)?;
    let runs: Vec<(Uuid, String)> = tasks
        .iter()
        .map(|t| (t.run_id, t.run_state.clone()))
        .collect();
    cancel_research_runs(conn, &runs, reason).await?;
    if ["running", "finishing", "ready", "writing"].contains(&job.state.as_str()) {
        one(qr::set_research_job_state(&mut *conn, job.id, "stopped", "person", "").await)?;
    }
    Ok(())
}

/// The states in which a course is still being built.
pub(super) const COURSE_BUILDING: [&str; 5] = [
    "scoping",
    "outline_ready",
    "researching",
    "authoring",
    "verifying",
];

impl Service {
    /// Ends a build. What was written stays out of reach: a partial module
    /// has no order worth studying, so it's only there to delete.
    pub async fn stop_course(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<LearningCourse, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let c = lock_owned_course(&mut tx, ws, user, id).await?;
        if !COURSE_BUILDING.contains(&c.state.as_str()) {
            return Err(AppError::conflict("this module isn't being built"));
        }
        halt_course(&mut tx, &c, "The module was stopped.").await?;
        let c = if c.part > 0 {
            drop_part(&mut tx, c, "").await?
        } else {
            one(ql::set_learning_course_state(&mut *tx, c.id, "stopped", "", c.round).await)?
        };
        tx.commit().await.map_err(db)?;
        Ok(c)
    }

    /// Stops a build if there is one and removes the module with its tutor
    /// chat.
    pub async fn delete_course(&self, ws: Uuid, user: Uuid, id: Uuid) -> Result<(), AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let c = lock_owned_course(&mut tx, ws, user, id).await?;
        let chat = c.chat_id;
        if COURSE_BUILDING.contains(&c.state.as_str()) {
            halt_course(&mut tx, &c, "The module was deleted.").await?;
            one(ql::set_learning_course_state(&mut *tx, c.id, "stopped", "", c.round).await)?;
        }
        tx.commit().await.map_err(db)?;
        self.delete_chat(ws, user, chat).await // the course goes with it
    }
}

#[cfg(test)]
#[path = "learning_tests.rs"]
mod tests;
