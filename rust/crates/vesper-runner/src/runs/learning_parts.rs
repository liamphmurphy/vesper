//! Port of `server/internal/runs/learning_parts.go`: a module longer than
//! `LEARNING_PART_MINUTES` is built in parts. Its first scoping run plans
//! every part and outlines the first; each later part is outlined when the
//! learner gets near the end of what's built (or asks for it), from what
//! they've done so far, then approved, researched, written and reviewed like
//! the first. The learner keeps studying the parts already built meanwhile,
//! and a part that fails or is stopped is dropped, leaving the module as it
//! was.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::learning::{
    CourseOutline, LEARNING_MAX_LESSONS, LEARNING_MAX_UNITS, LEARNING_ROLE_SCOPE,
    load_learning_env, lock_owned_course, parse_outline,
};
use super::learning_content::lesson_progress;
use super::learning_prompts::learning_level;
use super::{Service, truncate};
use crate::store::learning as ql;
use crate::store::models::{LearningAttempt, LearningCheck, LearningCourse};

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

fn one<T>(r: sqlx::Result<Option<T>>) -> Result<T, AppError> {
    super::chat::one(r)
}

/// Names a part's research job: the topic, and the part when there are
/// several.
pub(super) fn part_title(topic: &str, o: &CourseOutline, part: i32) -> String {
    let part = part.max(0) as usize;
    if part >= o.parts.len() {
        return topic.to_owned();
    }
    truncate(
        &format!("{topic}: part {}, {}", part + 1, o.parts[part].title),
        200,
    )
}

/// Abandons the part being built: its lessons and units go, and the module
/// is ready again with the parts it had. Callers hold the course's lock and
/// have stopped its runs.
pub(super) async fn drop_part(
    conn: &mut PgConnection,
    mut c: LearningCourse,
    msg: &str,
) -> Result<LearningCourse, AppError> {
    if c.part == 0 {
        return Err(AppError::internal(
            "dropPart: the first part can't be dropped",
        ));
    }
    if c.outline.is_some() {
        let mut o = parse_outline(&c)?;
        let from = o.first_unit(c.part);
        ql::delete_learning_lessons_from(&mut *conn, c.id, from as i32)
            .await
            .map_err(db)?;
        o.units.truncate(from);
        let raw = serde_json::to_value(&o).map_err(AppError::internal)?;
        c = one(ql::set_learning_course_outline(&mut *conn, c.id, &raw).await)?;
    }
    let c = one(ql::set_learning_course_part(&mut *conn, c.id, c.part - 1).await)?;
    one(ql::set_learning_course_state(&mut *conn, c.id, "ready", msg, 0).await)
}

impl Service {
    /// Starts outlining a module's next part.
    pub async fn start_next_part(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<LearningCourse, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let c = lock_owned_course(&mut tx, ws, user, id).await?;
        let c = start_next_part(&mut tx, c).await?;
        tx.commit().await.map_err(db)?;
        Ok(c)
    }

    /// Starts outlining the next part once the learner works in the last
    /// unit built, so it's ready to approve by the time they need it. It's
    /// best effort: the person can always start it themselves.
    pub(super) async fn plan_next_part_near(&self, ws: Uuid, user: Uuid, course: Uuid, unit: i32) {
        // Go ignores the result (`_ = s.tx(...)`): so does this.
        let _ = self.plan_next_part_near_tx(ws, user, course, unit).await;
    }

    async fn plan_next_part_near_tx(
        &self,
        ws: Uuid,
        user: Uuid,
        course: Uuid,
        unit: i32,
    ) -> Result<(), AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let c = lock_owned_course(&mut tx, ws, user, course).await?;
        let o = parse_outline(&c)?;
        if !has_next_part(&c, &o) || unit as usize + 1 != o.units.len() {
            return Ok(());
        }
        start_next_part(&mut tx, c).await?;
        tx.commit().await.map_err(db)
    }
}

/// Reports whether a ready module has a part still to build.
pub fn has_next_part(c: &LearningCourse, o: &CourseOutline) -> bool {
    c.state == "ready" && ((c.part + 1) as usize) < o.parts.len()
}

async fn start_next_part(
    conn: &mut PgConnection,
    c: LearningCourse,
) -> Result<LearningCourse, AppError> {
    if c.state != "ready" {
        return Err(AppError::conflict("finish building this part first"));
    }
    let o = parse_outline(&c)?;
    if !has_next_part(&c, &o) {
        return Err(AppError::conflict("this module has no more parts to build"));
    }
    let e = load_learning_env(conn, &c).await?;
    let prompt = learning_part_scope_prompt(conn, &c, &o).await?;
    let c = one(ql::set_learning_course_part(&mut *conn, c.id, c.part + 1).await)?;
    let c = one(ql::set_learning_course_state(&mut *conn, c.id, "scoping", "", 0).await)?;
    e.queue(conn, &c, LEARNING_ROLE_SCOPE, 0, 0, &prompt)
        .await?;
    Ok(c)
}

/// Asks for the next part's outline, with what the learner has done so far
/// so it can build on it.
async fn learning_part_scope_prompt(
    conn: &mut PgConnection,
    c: &LearningCourse,
    o: &CourseOutline,
) -> Result<String, AppError> {
    let next = (c.part + 1) as usize;
    let lessons = ql::list_learning_lessons(&mut *conn, c.id)
        .await
        .map_err(db)?;
    let checks = ql::list_learning_checks(&mut *conn, c.id)
        .await
        .map_err(db)?;
    let attempts = ql::list_learning_attempts(&mut *conn, c.id, c.user_id)
        .await
        .map_err(db)?;
    let mut by_lesson: HashMap<Uuid, Vec<LearningCheck>> = HashMap::new();
    for k in checks {
        by_lesson.entry(k.lesson_id).or_default().push(k);
    }
    let mut by_check: HashMap<Uuid, Vec<LearningAttempt>> = HashMap::new();
    let mut missed: HashSet<Uuid> = HashSet::new();
    for a in attempts {
        if a.correct == Some(false) {
            missed.insert(a.check_id);
        }
        by_check.entry(a.check_id).or_default().push(a);
    }
    let goal = if c.goal.is_empty() {
        "(none given)"
    } else {
        &c.goal
    };
    let mut b = String::new();
    // Writing to a String can't fail.
    let _ = write!(
        b,
        "Design the next part of a learning module.\nTopic: {}\nThe learner's goal: {}\nLevel: {}\n\nThe module's parts:\n",
        c.topic,
        goal,
        learning_level(&c.level)
    );
    for (i, p) in o.parts.iter().enumerate() {
        let mark = if i < next {
            " (built)"
        } else if i == next {
            " <- outline this one"
        } else {
            ""
        };
        let _ = writeln!(
            b,
            "{}. {} (about {} min): {}{}",
            i + 1,
            p.title,
            p.minutes,
            p.summary,
            mark
        );
    }
    b.push_str("\nAlready taught, with how the learner did. Use these keys as prerequisites; don't teach them again, and don't reuse their keys or unit titles:\n");
    let mut shaky: Vec<String> = Vec::new();
    let no_checks: Vec<LearningCheck> = Vec::new();
    for (i, l) in lessons.iter().enumerate() {
        if (i == 0 || l.unit_seq != lessons[i - 1].unit_seq)
            && l.unit_seq >= 0
            && (l.unit_seq as usize) < o.units.len()
        {
            let _ = writeln!(b, "Unit: {}", o.units[l.unit_seq as usize].title);
        }
        let checks = by_lesson.get(&l.id).unwrap_or(&no_checks);
        let mut how = match lesson_progress(checks, &by_check) {
            "new" => "not done yet",
            "complete" => "done",
            "solid" => "solid",
            _ => "",
        };
        if l.status == "known" {
            how = "already knew it";
        }
        let _ = writeln!(b, "- {}: {} ({})", l.key, l.title, how);
        if checks.iter().any(|k| missed.contains(&k.id)) {
            shaky.push(l.title.clone());
        }
    }
    if !shaky.is_empty() {
        let _ = write!(
            b,
            "\nThey got checks wrong in: {}. If this part builds on those, you may open with a short review lesson.\n",
            shaky.join("; ")
        );
    }
    let _ = write!(
        b,
        "\nOutline part {} only: about {} minutes, at most {} units and {} lessons. Leave parts out. Call submit_outline, then stop.",
        next + 1,
        o.parts[next].minutes,
        LEARNING_MAX_UNITS,
        LEARNING_MAX_LESSONS
    );
    Ok(b)
}

#[cfg(test)]
#[path = "learning_parts_tests.rs"]
mod tests;
