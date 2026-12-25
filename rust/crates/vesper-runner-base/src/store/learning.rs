//! Queries on the learning tables, called by the runs and runner modules.

use super::models::{
    LearningAttempt, LearningCheck, LearningCourse, LearningLesson, LearningRun, LearningSource,
};
use sqlx::PgExecutor;
use uuid::Uuid;

/// A row of the `ListLearningRuns` query: a course run with its run's state.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ListLearningRunsRow {
    pub run_id: Uuid,
    pub course_id: Uuid,
    pub role: String,
    pub round: i32,
    pub unit_seq: i32,
    pub part: i32,
    pub run_state: String,
}

/// ActiveLearningCourses.
pub async fn active_learning_courses<'e>(db: impl PgExecutor<'e>) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(r#"SELECT id FROM learning_courses WHERE state IN ('scoping', 'researching', 'authoring', 'verifying') ORDER BY created_at LIMIT 50"#)
        .fetch_all(db)
        .await
}

/// `CreateLearningAttempt`'s parameters.
#[derive(Debug, Clone)]
pub struct CreateLearningAttemptParams {
    pub check_id: Uuid,
    pub user_id: Uuid,
    pub response: Vec<String>,
    pub correct: Option<bool>,
    pub confidence: i16,
}

/// CreateLearningAttempt.
pub async fn create_learning_attempt<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateLearningAttemptParams,
) -> sqlx::Result<Option<LearningAttempt>> {
    sqlx::query_as(r#"INSERT INTO learning_attempts (check_id, user_id, response, correct, confidence) VALUES ($1, $2, $3, $4, $5) RETURNING id, check_id, user_id, response, correct, confidence, created_at"#)
        .bind(p.check_id)
        .bind(p.user_id)
        .bind(&p.response)
        .bind(p.correct)
        .bind(p.confidence)
        .fetch_optional(db)
        .await
}

/// `CreateLearningCheck`'s parameters.
#[derive(Debug, Clone)]
pub struct CreateLearningCheckParams {
    pub lesson_id: Uuid,
    pub seq: i32,
    pub objective: String,
    pub kind: String,
    pub prompt: String,
    pub options: Vec<String>,
    pub answer: String,
    pub rubric: String,
    pub explanation: String,
    pub sources: Vec<i32>,
}

/// CreateLearningCheck.
pub async fn create_learning_check<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateLearningCheckParams,
) -> sqlx::Result<()> {
    sqlx::query(r#"INSERT INTO learning_checks (lesson_id, seq, objective, kind, prompt, options, answer, rubric, explanation, sources)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)"#)
        .bind(p.lesson_id)
        .bind(p.seq)
        .bind(&p.objective)
        .bind(&p.kind)
        .bind(&p.prompt)
        .bind(&p.options)
        .bind(&p.answer)
        .bind(&p.rubric)
        .bind(&p.explanation)
        .bind(&p.sources)
        .execute(db)
        .await
        .map(|_| ())
}

/// `CreateLearningCourse`'s parameters.
#[derive(Debug, Clone)]
pub struct CreateLearningCourseParams {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub chat_id: Uuid,
    pub topic: String,
    pub goal: String,
    pub level: String,
    pub minutes_budget: i32,
    /// The chat the module was started from, which shows its card.
    pub origin_chat_id: Option<Uuid>,
    /// The turn in that chat that started it, whose reply the card sits under.
    pub origin_run_id: Option<Uuid>,
}

/// CreateLearningCourse.
pub async fn create_learning_course<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateLearningCourseParams,
) -> sqlx::Result<Option<LearningCourse>> {
    sqlx::query_as(r#"INSERT INTO learning_courses (workspace_id, user_id, chat_id, topic, goal, level, minutes_budget, origin_chat_id, origin_run_id)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id, workspace_id, user_id, chat_id, research_job_id, topic, goal, level, minutes_budget, state, error, round, max_sources, max_minutes, max_cost_micros, outline, current_lesson, created_at, ready_at, part, origin_chat_id, origin_run_id"#)
        .bind(p.workspace_id)
        .bind(p.user_id)
        .bind(p.chat_id)
        .bind(&p.topic)
        .bind(&p.goal)
        .bind(&p.level)
        .bind(p.minutes_budget)
        .bind(p.origin_chat_id)
        .bind(p.origin_run_id)
        .fetch_optional(db)
        .await
}

/// `CreateLearningLesson`'s parameters.
#[derive(Debug, Clone)]
pub struct CreateLearningLessonParams {
    pub course_id: Uuid,
    pub seq: i32,
    pub unit_seq: i32,
    pub key: String,
    pub title: String,
    pub objectives: Vec<String>,
    pub prereqs: Vec<String>,
    pub minutes: i32,
    pub status: String,
}

/// CreateLearningLesson.
pub async fn create_learning_lesson<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateLearningLessonParams,
) -> sqlx::Result<()> {
    sqlx::query(r#"INSERT INTO learning_lessons (course_id, seq, unit_seq, key, title, objectives, prereqs, minutes, status)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)"#)
        .bind(p.course_id)
        .bind(p.seq)
        .bind(p.unit_seq)
        .bind(&p.key)
        .bind(&p.title)
        .bind(&p.objectives)
        .bind(&p.prereqs)
        .bind(p.minutes)
        .bind(&p.status)
        .execute(db)
        .await
        .map(|_| ())
}

/// `CreateLearningRun`'s parameters.
#[derive(Debug, Clone)]
pub struct CreateLearningRunParams {
    pub run_id: Uuid,
    pub course_id: Uuid,
    pub role: String,
    pub round: i32,
    pub unit_seq: i32,
    pub part: i32,
}

/// CreateLearningRun.
pub async fn create_learning_run<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateLearningRunParams,
) -> sqlx::Result<()> {
    sqlx::query(r#"INSERT INTO learning_runs (run_id, course_id, role, round, unit_seq, part) VALUES ($1, $2, $3, $4, $5, $6)"#)
        .bind(p.run_id)
        .bind(p.course_id)
        .bind(&p.role)
        .bind(p.round)
        .bind(p.unit_seq)
        .bind(p.part)
        .execute(db)
        .await
        .map(|_| ())
}

/// `CreateLearningSource`'s parameters.
#[derive(Debug, Clone)]
pub struct CreateLearningSourceParams {
    pub course_id: Uuid,
    pub n: i32,
    pub title: String,
    pub url: String,
}

/// CreateLearningSource.
pub async fn create_learning_source<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateLearningSourceParams,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"INSERT INTO learning_sources (course_id, n, title, url) VALUES ($1, $2, $3, $4)"#,
    )
    .bind(p.course_id)
    .bind(p.n)
    .bind(&p.title)
    .bind(&p.url)
    .execute(db)
    .await
    .map(|_| ())
}

/// DeleteLearningChecks.
pub async fn delete_learning_checks<'e>(
    db: impl PgExecutor<'e>,
    lesson_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(r#"DELETE FROM learning_checks WHERE lesson_id = $1"#)
        .bind(lesson_id)
        .execute(db)
        .await
        .map(|_| ())
}

/// DeleteLearningLessonsFrom: drops a part that didn't get built: its units are the outline's last.
pub async fn delete_learning_lessons_from<'e>(
    db: impl PgExecutor<'e>,
    course_id: Uuid,
    unit_seq: i32,
) -> sqlx::Result<()> {
    sqlx::query(r#"DELETE FROM learning_lessons WHERE course_id = $1 AND unit_seq >= $2"#)
        .bind(course_id)
        .bind(unit_seq)
        .execute(db)
        .await
        .map(|_| ())
}

/// GetLearningCheck.
pub async fn get_learning_check<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    course_id: Uuid,
) -> sqlx::Result<Option<LearningCheck>> {
    sqlx::query_as(r#"SELECT k.id, k.lesson_id, k.seq, k.objective, k.kind, k.prompt, k.options, k.answer, k.rubric, k.explanation, k.sources FROM learning_checks k JOIN learning_lessons l ON l.id = k.lesson_id WHERE k.id = $1 AND l.course_id = $2"#)
        .bind(id)
        .bind(course_id)
        .fetch_optional(db)
        .await
}

/// GetLearningCourse.
pub async fn get_learning_course<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<LearningCourse>> {
    sqlx::query_as(r#"SELECT id, workspace_id, user_id, chat_id, research_job_id, topic, goal, level, minutes_budget, state, error, round, max_sources, max_minutes, max_cost_micros, outline, current_lesson, created_at, ready_at, part, origin_chat_id, origin_run_id FROM learning_courses WHERE id = $1 AND workspace_id = $2 AND user_id = $3"#)
        .bind(id)
        .bind(workspace_id)
        .bind(user_id)
        .fetch_optional(db)
        .await
}

/// GetLearningLessonByKey.
pub async fn get_learning_lesson_by_key<'e>(
    db: impl PgExecutor<'e>,
    course_id: Uuid,
    key: &str,
) -> sqlx::Result<Option<LearningLesson>> {
    sqlx::query_as(r#"SELECT id, course_id, seq, unit_seq, key, title, objectives, prereqs, minutes, status, body, issues FROM learning_lessons WHERE course_id = $1 AND key = $2"#)
        .bind(course_id)
        .bind(key)
        .fetch_optional(db)
        .await
}

/// GetLearningRun.
pub async fn get_learning_run<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Option<LearningRun>> {
    sqlx::query_as(r#"SELECT run_id, course_id, role, round, unit_seq, part FROM learning_runs WHERE run_id = $1"#)
        .bind(run_id)
        .fetch_optional(db)
        .await
}

/// LearningCheckUnit: the unit a check's lesson is in (`None` when the check isn't in the course).
pub async fn learning_check_unit<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    course_id: Uuid,
) -> sqlx::Result<Option<i32>> {
    sqlx::query_scalar(r#"SELECT l.unit_seq FROM learning_checks k JOIN learning_lessons l ON l.id = k.lesson_id WHERE k.id = $1 AND l.course_id = $2"#)
        .bind(id)
        .bind(course_id)
        .fetch_optional(db)
        .await
}

/// LearningCourseForChat.
pub async fn learning_course_for_chat<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Option<LearningCourse>> {
    sqlx::query_as(r#"SELECT id, workspace_id, user_id, chat_id, research_job_id, topic, goal, level, minutes_budget, state, error, round, max_sources, max_minutes, max_cost_micros, outline, current_lesson, created_at, ready_at, part, origin_chat_id, origin_run_id FROM learning_courses WHERE chat_id = $1"#)
        .bind(chat_id)
        .fetch_optional(db)
        .await
}

/// A row of `ListLearningCoursesForOriginChat`: a module with the reply of
/// the turn that started it, which its card sits under.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct OriginChatLearningCourse {
    #[sqlx(flatten)]
    pub course: LearningCourse,
    /// The starting turn's last assistant message; none while that turn is
    /// still running, or if it ended without a reply.
    pub message_id: Option<Uuid>,
}

/// ListLearningCoursesForOriginChat: the modules started from a chat the
/// person owns, oldest first, for that chat's cards.
pub async fn list_learning_courses_for_origin_chat<'e>(
    db: impl PgExecutor<'e>,
    origin_chat_id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Vec<OriginChatLearningCourse>> {
    sqlx::query_as(r#"SELECT c.id, c.workspace_id, c.user_id, c.chat_id, c.research_job_id, c.topic, c.goal, c.level, c.minutes_budget, c.state, c.error, c.round, c.max_sources, c.max_minutes, c.max_cost_micros, c.outline, c.current_lesson, c.created_at, c.ready_at, c.part, c.origin_chat_id, c.origin_run_id, m.id AS message_id
FROM learning_courses c
LEFT JOIN LATERAL (
  SELECT id FROM chat_messages
  WHERE run_id = c.origin_run_id AND session_id = c.origin_chat_id AND role = 'assistant'
  ORDER BY seq DESC LIMIT 1
) m ON true
WHERE c.origin_chat_id = $1 AND c.workspace_id = $2 AND c.user_id = $3
ORDER BY c.created_at, c.id LIMIT 50"#)
        .bind(origin_chat_id)
        .bind(workspace_id)
        .bind(user_id)
        .fetch_all(db)
        .await
}

/// LearningCourseSpend: what the part being built has cost so far: its own runs and its researchers.
pub async fn learning_course_spend<'e>(
    db: impl PgExecutor<'e>,
    course_id: Uuid,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(r#"SELECT coalesce(sum(r.cost_usd_micros), 0)::bigint FROM runs r WHERE r.id IN (
  SELECT l.run_id FROM learning_runs l JOIN learning_courses c ON c.id = l.course_id WHERE l.course_id = $1 AND l.part = c.part
  UNION SELECT t.run_id FROM research_tasks t JOIN learning_courses c ON c.research_job_id = t.job_id WHERE c.id = $1)"#)
        .bind(course_id)
        .fetch_one(db)
        .await
}

/// ListLearningAttempts: oldest first, so the first with a verdict is what "right first try" reads. By time: uuid_v7 ids made within the same millisecond sort at random.
pub async fn list_learning_attempts<'e>(
    db: impl PgExecutor<'e>,
    course_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Vec<LearningAttempt>> {
    sqlx::query_as(r#"SELECT a.id, a.check_id, a.user_id, a.response, a.correct, a.confidence, a.created_at FROM learning_attempts a JOIN learning_checks k ON k.id = a.check_id JOIN learning_lessons l ON l.id = k.lesson_id
WHERE l.course_id = $1 AND a.user_id = $2 ORDER BY a.created_at, a.id"#)
        .bind(course_id)
        .bind(user_id)
        .fetch_all(db)
        .await
}

/// ListLearningChecks.
pub async fn list_learning_checks<'e>(
    db: impl PgExecutor<'e>,
    course_id: Uuid,
) -> sqlx::Result<Vec<LearningCheck>> {
    sqlx::query_as(r#"SELECT k.id, k.lesson_id, k.seq, k.objective, k.kind, k.prompt, k.options, k.answer, k.rubric, k.explanation, k.sources FROM learning_checks k JOIN learning_lessons l ON l.id = k.lesson_id WHERE l.course_id = $1 ORDER BY l.seq, k.seq"#)
        .bind(course_id)
        .fetch_all(db)
        .await
}

/// ListLearningLessons.
pub async fn list_learning_lessons<'e>(
    db: impl PgExecutor<'e>,
    course_id: Uuid,
) -> sqlx::Result<Vec<LearningLesson>> {
    sqlx::query_as(r#"SELECT id, course_id, seq, unit_seq, key, title, objectives, prereqs, minutes, status, body, issues FROM learning_lessons WHERE course_id = $1 ORDER BY seq"#)
        .bind(course_id)
        .fetch_all(db)
        .await
}

/// ListLearningRuns.
pub async fn list_learning_runs<'e>(
    db: impl PgExecutor<'e>,
    course_id: Uuid,
) -> sqlx::Result<Vec<ListLearningRunsRow>> {
    sqlx::query_as(r#"SELECT l.run_id, l.course_id, l.role, l.round, l.unit_seq, l.part, r.state AS run_state FROM learning_runs l JOIN runs r ON r.id = l.run_id WHERE l.course_id = $1 ORDER BY r.created_at, l.run_id"#)
        .bind(course_id)
        .fetch_all(db)
        .await
}

/// ListLearningSources.
pub async fn list_learning_sources<'e>(
    db: impl PgExecutor<'e>,
    course_id: Uuid,
) -> sqlx::Result<Vec<LearningSource>> {
    sqlx::query_as(
        r#"SELECT course_id, n, title, url FROM learning_sources WHERE course_id = $1 ORDER BY n"#,
    )
    .bind(course_id)
    .fetch_all(db)
    .await
}

/// LockLearningAttempt.
pub async fn lock_learning_attempt<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    user_id: Uuid,
    course_id: Uuid,
) -> sqlx::Result<Option<LearningAttempt>> {
    sqlx::query_as(r#"SELECT a.id, a.check_id, a.user_id, a.response, a.correct, a.confidence, a.created_at FROM learning_attempts a JOIN learning_checks k ON k.id = a.check_id JOIN learning_lessons l ON l.id = k.lesson_id
WHERE a.id = $1 AND a.user_id = $2 AND l.course_id = $3 FOR UPDATE OF a"#)
        .bind(id)
        .bind(user_id)
        .bind(course_id)
        .fetch_optional(db)
        .await
}

/// LockLearningCourse.
pub async fn lock_learning_course<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<LearningCourse>> {
    sqlx::query_as(r#"SELECT id, workspace_id, user_id, chat_id, research_job_id, topic, goal, level, minutes_budget, state, error, round, max_sources, max_minutes, max_cost_micros, outline, current_lesson, created_at, ready_at, part, origin_chat_id, origin_run_id FROM learning_courses WHERE id = $1 FOR UPDATE"#)
        .bind(id)
        .fetch_optional(db)
        .await
}

/// NextLearningLessonSeq.
pub async fn next_learning_lesson_seq<'e>(
    db: impl PgExecutor<'e>,
    course_id: Uuid,
) -> sqlx::Result<i32> {
    sqlx::query_scalar(
        r#"SELECT coalesce(max(seq) + 1, 0)::int FROM learning_lessons WHERE course_id = $1"#,
    )
    .bind(course_id)
    .fetch_one(db)
    .await
}

/// SetLearningAttemptCorrect.
pub async fn set_learning_attempt_correct<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    correct: Option<bool>,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE learning_attempts SET correct = $2 WHERE id = $1"#)
        .bind(id)
        .bind(correct)
        .execute(db)
        .await
        .map(|_| ())
}

/// `SetLearningCourseLimits`'s parameters.
#[derive(Debug, Clone)]
pub struct SetLearningCourseLimitsParams {
    pub id: Uuid,
    pub max_sources: i32,
    pub max_minutes: i32,
    pub max_cost_micros: Option<i64>,
    pub research_job_id: Option<Uuid>,
}

/// SetLearningCourseLimits.
pub async fn set_learning_course_limits<'e>(
    db: impl PgExecutor<'e>,
    p: &SetLearningCourseLimitsParams,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE learning_courses SET max_sources = $2, max_minutes = $3, max_cost_micros = $4, research_job_id = $5 WHERE id = $1"#)
        .bind(p.id)
        .bind(p.max_sources)
        .bind(p.max_minutes)
        .bind(p.max_cost_micros)
        .bind(p.research_job_id)
        .execute(db)
        .await
        .map(|_| ())
}

/// SetLearningCourseOutline.
pub async fn set_learning_course_outline<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    outline: &serde_json::Value,
) -> sqlx::Result<Option<LearningCourse>> {
    sqlx::query_as(r#"UPDATE learning_courses SET outline = $2 WHERE id = $1 RETURNING id, workspace_id, user_id, chat_id, research_job_id, topic, goal, level, minutes_budget, state, error, round, max_sources, max_minutes, max_cost_micros, outline, current_lesson, created_at, ready_at, part, origin_chat_id, origin_run_id"#)
        .bind(id)
        .bind(outline)
        .fetch_optional(db)
        .await
}

/// SetLearningCoursePart.
pub async fn set_learning_course_part<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    part: i32,
) -> sqlx::Result<Option<LearningCourse>> {
    sqlx::query_as(r#"UPDATE learning_courses SET part = $2 WHERE id = $1 RETURNING id, workspace_id, user_id, chat_id, research_job_id, topic, goal, level, minutes_budget, state, error, round, max_sources, max_minutes, max_cost_micros, outline, current_lesson, created_at, ready_at, part, origin_chat_id, origin_run_id"#)
        .bind(id)
        .bind(part)
        .fetch_optional(db)
        .await
}

/// SetLearningCourseState.
pub async fn set_learning_course_state<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    state: &str,
    error: &str,
    round: i32,
) -> sqlx::Result<Option<LearningCourse>> {
    sqlx::query_as(r#"UPDATE learning_courses SET state = $2, error = $3, round = $4,
  ready_at = CASE WHEN $2 = 'ready' THEN now() ELSE ready_at END
WHERE id = $1 RETURNING id, workspace_id, user_id, chat_id, research_job_id, topic, goal, level, minutes_budget, state, error, round, max_sources, max_minutes, max_cost_micros, outline, current_lesson, created_at, ready_at, part, origin_chat_id, origin_run_id"#)
        .bind(id)
        .bind(state)
        .bind(error)
        .bind(round)
        .fetch_optional(db)
        .await
}

/// SetLearningCurrentLesson.
pub async fn set_learning_current_lesson<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    current_lesson: &str,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE learning_courses SET current_lesson = $2 WHERE id = $1"#)
        .bind(id)
        .bind(current_lesson)
        .execute(db)
        .await
        .map(|_| ())
}

/// SetLearningLessonContent.
pub async fn set_learning_lesson_content<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    body: &serde_json::Value,
    minutes: i32,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE learning_lessons SET body = $2, minutes = $3, status = 'written' WHERE id = $1"#,
    )
    .bind(id)
    .bind(body)
    .bind(minutes)
    .execute(db)
    .await
    .map(|_| ())
}

/// SetLearningLessonStatus.
pub async fn set_learning_lesson_status<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    status: &str,
    issues: &[String],
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE learning_lessons SET status = $2, issues = $3 WHERE id = $1"#)
        .bind(id)
        .bind(status)
        .bind(issues)
        .execute(db)
        .await
        .map(|_| ())
}
