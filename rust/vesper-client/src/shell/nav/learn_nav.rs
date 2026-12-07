//! Learn study & courses sidebar navigator helpers and command routing (`LearnNav.swift`).

use super::command_input::ShNavCommandInput;

const STUDY_NAV_ID: &str = "study";
const BACK_ACTION: &str = "back";
const DELETE_ACTION: &str = "delete";
const PLAN_NEXT_ITEM: &str = "plan-next";
const STOP_BUILD_ITEM: &str = "stop-build";
const REVIEW_ITEM: &str = "review";

const COURSES_NAV_ID: &str = "learn-courses";
const NEW_COURSE_ACTION: &str = "new-course";
const COURSES_SEARCH_ID: &str = "learn-search";
const RETRY_COURSES_ITEM: &str = "retry";
const OPEN_NEW_TAB_MENU: &str = "open-new-tab";
const COPY_LINK_MENU: &str = "copy-link";

/// Minimal course summary projection for search filtering.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShNavLearnCourseFilterInput {
    pub topic: String,
    pub next_lesson: Option<String>,
    pub build_note: String,
}

/// Routed action for `LearnNav.action(for:lessonKeys:)`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavLearnStudyAction {
    Back,
    Delete,
    PlanNext,
    StopBuild,
    ReviewOutline { new_tab: bool },
    SelectLesson { key: String, new_tab: bool },
}

/// Routed action for `LearnNav.coursesAction(for:)`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavLearnCoursesAction {
    NewCourse,
    Search { value: String },
    Retry,
    OpenCourse { id: String, new_tab: bool },
    CopyLink { id: String },
}

/// Computes the 0-based part index for `LearnNav.nextPart`, or `None` if no next part exists.
#[uniffi::export]
pub fn sh_nav_learn_next_part_zero_based(state: String, part: i64, parts: i64) -> Option<i64> {
    let building = state != "ready";
    let part_zero_based = if building { part } else { part + 1 };
    if parts < 2 || (!building && part_zero_based >= parts) {
        None
    } else {
        Some(part_zero_based)
    }
}

/// Filters course indices by `search` across topic, nextLesson, and buildNote.
#[uniffi::export]
pub fn sh_nav_learn_filter_courses(
    courses: Vec<ShNavLearnCourseFilterInput>,
    search: String,
) -> Vec<u32> {
    let needle = search.trim().to_lowercase();
    if needle.is_empty() {
        return (0..courses.len() as u32).collect();
    }
    courses
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let hit = c.topic.to_lowercase().contains(&needle)
                || c.next_lesson
                    .as_ref()
                    .is_some_and(|n| n.to_lowercase().contains(&needle))
                || c.build_note.to_lowercase().contains(&needle);
            hit.then_some(i as u32)
        })
        .collect()
}

/// Routes a `NativeCommand` for the Learn study navigator.
#[uniffi::export]
pub fn sh_nav_learn_route_study_command(
    cmd: ShNavCommandInput,
    lesson_keys: Vec<String>,
) -> Option<ShNavLearnStudyAction> {
    if cmd.nav_id != STUDY_NAV_ID {
        return None;
    }
    match cmd.kind.as_str() {
        "navAction" => match cmd.target_id.as_str() {
            BACK_ACTION => Some(ShNavLearnStudyAction::Back),
            DELETE_ACTION => Some(ShNavLearnStudyAction::Delete),
            _ => None,
        },
        "navActivate" => match cmd.target_id.as_str() {
            PLAN_NEXT_ITEM => Some(ShNavLearnStudyAction::PlanNext),
            STOP_BUILD_ITEM => Some(ShNavLearnStudyAction::StopBuild),
            REVIEW_ITEM => Some(ShNavLearnStudyAction::ReviewOutline {
                new_tab: cmd.new_tab,
            }),
            other => {
                if lesson_keys.iter().any(|k| k == other) {
                    Some(ShNavLearnStudyAction::SelectLesson {
                        key: other.to_string(),
                        new_tab: cmd.new_tab,
                    })
                } else {
                    None
                }
            }
        },
        _ => None,
    }
}

/// Routes a `NativeCommand` for the Learn courses index navigator.
#[uniffi::export]
pub fn sh_nav_learn_route_courses_command(
    cmd: ShNavCommandInput,
) -> Option<ShNavLearnCoursesAction> {
    if cmd.nav_id != COURSES_NAV_ID {
        return None;
    }
    match cmd.kind.as_str() {
        "navAction" => match cmd.target_id.as_str() {
            NEW_COURSE_ACTION => Some(ShNavLearnCoursesAction::NewCourse),
            OPEN_NEW_TAB_MENU => Some(ShNavLearnCoursesAction::OpenCourse {
                id: cmd.value?,
                new_tab: true,
            }),
            COPY_LINK_MENU => Some(ShNavLearnCoursesAction::CopyLink { id: cmd.value? }),
            _ => None,
        },
        "navSearch" if cmd.target_id == COURSES_SEARCH_ID => {
            Some(ShNavLearnCoursesAction::Search {
                value: cmd.value.unwrap_or_default(),
            })
        }
        "navActivate" => {
            if cmd.target_id == RETRY_COURSES_ITEM {
                Some(ShNavLearnCoursesAction::Retry)
            } else {
                Some(ShNavLearnCoursesAction::OpenCourse {
                    id: cmd.target_id,
                    new_tab: cmd.new_tab,
                })
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learn_next_part_and_routing() {
        assert_eq!(
            sh_nav_learn_next_part_zero_based("ready".into(), 0, 2),
            Some(1)
        );
        assert_eq!(
            sh_nav_learn_next_part_zero_based("ready".into(), 1, 2),
            None
        );
        assert_eq!(
            sh_nav_learn_next_part_zero_based("scoping".into(), 1, 2),
            Some(1)
        );

        assert_eq!(
            sh_nav_learn_route_study_command(
                ShNavCommandInput {
                    kind: "navActivate".into(),
                    nav_id: "study".into(),
                    target_id: "u1-l1".into(),
                    value: None,
                    menu_item_id: None,
                    new_tab: true,
                },
                vec!["u1-l1".into()]
            ),
            Some(ShNavLearnStudyAction::SelectLesson {
                key: "u1-l1".into(),
                new_tab: true
            })
        );
    }
}
