//! Port of `server/internal/runs/learning_advance.go`: moving building
//! courses forward (scoping, research, authoring, review) from the runner's
//! sweep and from the end of a course's or researcher's run, so nothing
//! depends on any one signal.

use std::collections::HashMap;
use std::fmt::Write;

use serde_json::json;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;
use vesper_core::error::AppError;

use super::TERMINAL;
use super::chat::one;
use super::learning::{
    CourseOutline, LEARNING_ROLE_AUTHOR, LEARNING_ROLE_REVIEW, LearningEnv, cancel_learning_runs,
    load_learning_env, parse_outline,
};
use super::learning_parts::drop_part;
use super::learning_prompts::{learning_author_prompt, learning_review_prompt};
use super::research::{RESEARCH_FINDINGS_RUNES, join_errors, parse_findings};
use crate::store::learning as ql;
use crate::store::models::{LearningCourse, LearningLesson, LearningSource};
use crate::store::research::{self as qr, ListResearchTasksRow};

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// Moves every building course forward. The runner's sweep calls it, and so
/// does the end of a course's or researcher's run. A course that fails to
/// advance doesn't stop the others; the errors are joined.
pub async fn advance_learning_courses(pool: &PgPool) -> Result<(), AppError> {
    let ids = ql::active_learning_courses(pool).await.map_err(db)?;
    let mut errs = Vec::new();
    for id in ids {
        if let Err(e) = advance_in_tx(pool, id).await {
            errs.push(e);
        }
    }
    join_errors(errs)
}

async fn advance_in_tx(pool: &PgPool, id: Uuid) -> Result<(), AppError> {
    let mut tx = pool.begin().await.map_err(db)?;
    advance_learning_course(&mut tx, id).await?;
    tx.commit().await.map_err(db)
}

async fn advance_learning_course(conn: &mut PgConnection, id: Uuid) -> Result<(), AppError> {
    let c = one(ql::lock_learning_course(&mut *conn, id).await)?;
    let rows = ql::list_learning_runs(&mut *conn, id).await.map_err(db)?;
    let mut live = rows
        .iter()
        .any(|r| !TERMINAL.contains(&r.run_state.as_str()));
    match c.state.as_str() {
        "scoping" => {
            if live {
                return Ok(());
            }
            if !has_part_outline(&c) {
                if c.part > 0 {
                    return fail_course(conn, c, "Its outline couldn't be drafted. Try again.")
                        .await;
                }
                return fail_course(
                    conn,
                    c,
                    "The outline couldn't be drafted. Delete this module and try again.",
                )
                .await;
            }
            one(ql::set_learning_course_state(&mut *conn, c.id, "outline_ready", "", 0).await)?;
            Ok(())
        }
        "researching" => advance_course_research(conn, c).await,
        "authoring" | "verifying" => {
            let mut over = false;
            if let Some(cap) = c.max_cost_micros {
                let spent = ql::learning_course_spend(&mut *conn, c.id)
                    .await
                    .map_err(db)?;
                over = spent >= cap;
            }
            if over && live {
                cancel_learning_runs(conn, &c, "The module reached its spend limit.").await?;
                live = false;
            }
            if live {
                return Ok(());
            }
            advance_course_round(conn, c, over).await
        }
        _ => Ok(()),
    }
}

/// Ends a build that can't go on. A later part is dropped instead, so what
/// was built stays to study.
pub(super) async fn fail_course(
    conn: &mut PgConnection,
    c: LearningCourse,
    msg: &str,
) -> Result<(), AppError> {
    if c.part > 0 {
        let note = format!("Part {} couldn't be built. {msg}", c.part + 1);
        drop_part(conn, c, note.trim()).await?;
        return Ok(());
    }
    one(ql::set_learning_course_state(&mut *conn, c.id, "failed", msg, c.round).await)?;
    Ok(())
}

/// Reports whether scoping produced units for the part being built.
fn has_part_outline(c: &LearningCourse) -> bool {
    if c.outline.is_none() {
        return false;
    }
    parse_outline(c).is_ok_and(|o| o.first_unit(c.part) < o.units.len())
}

async fn advance_course_research(
    conn: &mut PgConnection,
    c: LearningCourse,
) -> Result<(), AppError> {
    let Some(job_id) = c.research_job_id else {
        return fail_course(conn, c, "The module's research was lost.").await;
    };
    let job = one(qr::lock_research_job(&mut *conn, job_id).await)?;
    match job.state.as_str() {
        "ready" => {}
        "failed" => {
            return fail_course(
                conn,
                c,
                &format!("Research found nothing to build on. {}", job.error),
            )
            .await;
        }
        "stopped" => {
            if c.part > 0 {
                drop_part(conn, c, "").await?;
                return Ok(());
            }
            one(ql::set_learning_course_state(&mut *conn, c.id, "stopped", "", c.round).await)?;
            return Ok(());
        }
        _ => return Ok(()),
    }
    let tasks = qr::list_research_tasks(&mut *conn, job.id)
        .await
        .map_err(db)?;
    number_course_sources(conn, c.id, &tasks).await?;
    one(qr::set_research_job_state(&mut *conn, job.id, "done", &job.stop_reason, "").await)?;
    let c = one(ql::set_learning_course_state(&mut *conn, c.id, "authoring", "", 0).await)?;
    queue_course_authors(conn, &c).await
}

/// Gives each page the researchers cited one number, which lessons then
/// cite. A later part's pages carry on from the earlier parts'.
async fn number_course_sources(
    conn: &mut PgConnection,
    course: Uuid,
    tasks: &[ListResearchTasksRow],
) -> Result<(), AppError> {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut n = 0i32;
    let have = ql::list_learning_sources(&mut *conn, course)
        .await
        .map_err(db)?;
    for s in &have {
        seen.insert(s.url.clone());
        n = n.max(s.n);
    }
    for t in tasks {
        let found = parse_findings(&t.findings)?;
        for f in &found {
            for src in &f.sources {
                if seen.contains(&src.url) {
                    continue;
                }
                seen.insert(src.url.clone());
                n += 1;
                let mut title = src.title.trim().to_owned();
                if title.is_empty() {
                    title = src.url.clone();
                }
                ql::create_learning_source(
                    &mut *conn,
                    &ql::CreateLearningSourceParams {
                        course_id: course,
                        n,
                        title,
                        url: src.url.clone(),
                    },
                )
                .await
                .map_err(db)?;
            }
        }
    }
    Ok(())
}

/// Runs when a pass's runs have all ended: review what was written, rewrite
/// what failed once, then finish.
async fn advance_course_round(
    conn: &mut PgConnection,
    c: LearningCourse,
    over: bool,
) -> Result<(), AppError> {
    let lessons = ql::list_learning_lessons(&mut *conn, c.id)
        .await
        .map_err(db)?;
    let count = |status: &str| lessons.iter().filter(|l| l.status == status).count();
    let (pending, written) = (count("pending"), count("written"));
    if over {
        return finish_course(
            conn,
            c,
            &lessons,
            "The module reached its spend limit first.",
        )
        .await;
    }
    if c.state == "authoring" {
        if written > 0 {
            let c = one(
                ql::set_learning_course_state(&mut *conn, c.id, "verifying", "", c.round).await,
            )?;
            return queue_course_reviewers(conn, &c).await;
        }
        if c.round == 0 {
            let c = one(ql::set_learning_course_state(&mut *conn, c.id, "authoring", "", 1).await)?;
            return queue_course_authors(conn, &c).await;
        }
        return finish_course(conn, c, &lessons, "").await;
    }
    // Review has finished. One more pass covers what it failed or didn't reach.
    if c.round == 0 && pending > 0 {
        let c = one(ql::set_learning_course_state(&mut *conn, c.id, "authoring", "", 1).await)?;
        return queue_course_authors(conn, &c).await;
    }
    if c.round == 0 && written > 0 {
        let c = one(ql::set_learning_course_state(&mut *conn, c.id, "verifying", "", 1).await)?;
        return queue_course_reviewers(conn, &c).await;
    }
    finish_course(conn, c, &lessons, "").await
}

/// Keeps what exists: a lesson that didn't make it is flagged, not hidden,
/// unless nothing at all was written.
async fn finish_course(
    conn: &mut PgConnection,
    c: LearningCourse,
    lessons: &[LearningLesson],
    why: &str,
) -> Result<(), AppError> {
    let o = parse_outline(&c)?;
    let from = o.first_unit(c.part) as i32;
    let empty_body = json!([]);
    let mut usable = 0;
    for l in lessons {
        if l.unit_seq < from {
            continue; // an earlier part's
        }
        let mut issues = l.issues.clone();
        match l.status.as_str() {
            "verified" => {
                usable += 1;
                continue;
            }
            "flagged" => {
                if l.body != empty_body {
                    usable += 1;
                }
                continue;
            }
            "written" => {
                usable += 1;
                issues.push(
                    format!("The reviewer didn't finish this lesson, so treat it with care. {why}")
                        .trim()
                        .to_owned(),
                );
            }
            "pending" => {
                if l.body != empty_body {
                    usable += 1; // a failed rewrite keeps its reviewer's issues
                    issues.push(format!("It couldn't be rewritten. {why}").trim().to_owned());
                } else {
                    issues = vec![
                        format!("This lesson couldn't be written. {why}")
                            .trim()
                            .to_owned(),
                    ];
                }
            }
            _ => continue,
        }
        ql::set_learning_lesson_status(&mut *conn, l.id, "flagged", &issues)
            .await
            .map_err(db)?;
    }
    if usable == 0 {
        return fail_course(conn, c, format!("No lesson could be written. {why}").trim()).await;
    }
    one(ql::set_learning_course_state(&mut *conn, c.id, "ready", "", c.round).await)?;
    Ok(())
}

pub(super) struct CourseBuild {
    pub(super) env: LearningEnv,
    pub(super) outline: CourseOutline,
    pub(super) active: Vec<usize>,
    pub(super) tasks: Vec<ListResearchTasksRow>,
    pub(super) sources: Vec<LearningSource>,
    pub(super) numbered: HashMap<String, i32>,
    pub(super) lessons: Vec<LearningLesson>,
}

pub(super) async fn load_course_build(
    conn: &mut PgConnection,
    c: &LearningCourse,
) -> Result<CourseBuild, AppError> {
    let env = load_learning_env(conn, c).await?;
    let outline = parse_outline(c)?;
    let active = outline.active_units(c.part);
    let tasks = match c.research_job_id {
        Some(job) => qr::list_research_tasks(&mut *conn, job).await.map_err(db)?,
        None => Vec::new(),
    };
    let sources = ql::list_learning_sources(&mut *conn, c.id)
        .await
        .map_err(db)?;
    let numbered = sources.iter().map(|s| (s.url.clone(), s.n)).collect();
    let lessons = ql::list_learning_lessons(&mut *conn, c.id)
        .await
        .map_err(db)?;
    Ok(CourseBuild {
        env,
        outline,
        active,
        tasks,
        sources,
        numbered,
        lessons,
    })
}

impl CourseBuild {
    /// Renders a unit's research with the course's source numbers.
    pub(super) fn unit_findings(&self, unit: i32) -> String {
        const NONE: &str = "(No research for this unit.)";
        let Some(i) = self
            .active
            .iter()
            .position(|a| *a as i64 == i64::from(unit))
        else {
            return NONE.to_owned();
        };
        let Some(task) = self.tasks.get(i) else {
            return NONE.to_owned();
        };
        let Ok(found) = parse_findings(&task.findings) else {
            return NONE.to_owned();
        };
        let mut out = String::new();
        let mut runes = 0;
        for f in &found {
            let nums: String = f
                .sources
                .iter()
                .map(|s| format!("[{}]", self.numbered.get(&s.url).copied().unwrap_or(0)))
                .collect();
            let mut line = format!("- {}", f.claim);
            if !f.detail.is_empty() {
                let _ = write!(line, " ({})", f.detail);
            }
            let _ = writeln!(line, " {nums}");
            let line_runes = line.chars().count();
            if runes + line_runes > RESEARCH_FINDINGS_RUNES {
                out.push_str("(Remaining findings were left out for length.)\n");
                break;
            }
            runes += line_runes;
            out.push_str(&line);
        }
        if out.is_empty() {
            return "(The researcher for this unit found nothing.)".to_owned();
        }
        out
    }

    /// The units that have a lesson in `status`, in lesson order.
    fn units_with(&self, status: &str) -> Vec<i32> {
        let mut out = Vec::new();
        for l in &self.lessons {
            if l.status == status && !out.contains(&l.unit_seq) {
                out.push(l.unit_seq);
            }
        }
        out
    }
}

async fn queue_course_authors(conn: &mut PgConnection, c: &LearningCourse) -> Result<(), AppError> {
    let b = load_course_build(conn, c).await?;
    for unit in b.units_with("pending") {
        b.env
            .queue(
                conn,
                c,
                LEARNING_ROLE_AUTHOR,
                c.round,
                unit,
                &learning_author_prompt(c, &b, unit),
            )
            .await?;
    }
    Ok(())
}

async fn queue_course_reviewers(
    conn: &mut PgConnection,
    c: &LearningCourse,
) -> Result<(), AppError> {
    let b = load_course_build(conn, c).await?;
    let checks = ql::list_learning_checks(&mut *conn, c.id)
        .await
        .map_err(db)?;
    for unit in b.units_with("written") {
        b.env
            .queue(
                conn,
                c,
                LEARNING_ROLE_REVIEW,
                c.round,
                unit,
                &learning_review_prompt(c, &b, &checks, unit),
            )
            .await?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "learning_advance_tests.rs"]
mod tests;
