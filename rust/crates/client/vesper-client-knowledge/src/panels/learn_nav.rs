//! Learn sidebar navigator model builders (study view and courses index). Swift maps the
//! `KlLearnNav*` records onto the generated `NavModel` (icons, tones and context menus are
//! carried as plain strings / flags).

use super::learn::{course_building, state_label};

const STUDY_NAV_ID: &str = "study";
const PLAN_NEXT_ITEM: &str = "plan-next";
const STOP_BUILD_ITEM: &str = "stop-build";
const REVIEW_ITEM: &str = "review";
const SCOPING_ITEM: &str = "scoping";
const BUILDING_ITEM: &str = "building";
const NEXT_ERROR_ITEM: &str = "next-error";
const RETRY_COURSES_ITEM: &str = "retry";

#[derive(Debug, Clone, PartialEq, Eq, Default, uniffi::Record)]
pub struct KlLearnNavItem {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub icon: Option<String>,
    /// A `Tone` raw value.
    pub status: Option<String>,
    pub trailing: Option<String>,
    pub href: Option<String>,
    pub disabled: bool,
    /// Whether the item carries the course context menu (Open in New Tab / Copy Link).
    pub course_menu: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, uniffi::Record)]
pub struct KlLearnNavSection {
    pub id: String,
    pub title: Option<String>,
    pub items: Vec<KlLearnNavItem>,
    pub badge_text: Option<String>,
    pub empty_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlLearnNavModel {
    pub id: String,
    pub title: String,
    pub sections: Vec<KlLearnNavSection>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlLearnStudyLesson {
    pub key: String,
    pub title: String,
    pub unit: String,
    pub done: bool,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlLearnStudyNextPart {
    pub part: i64,
    pub parts: i64,
    pub title: Option<String>,
    pub state: String,
    pub building: bool,
    pub error: Option<String>,
    pub build_note: Option<String>,
    pub plan_pending: bool,
    pub stop_pending: bool,
    pub action_error: Option<String>,
    pub course_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlLearnStudyInput {
    pub topic: String,
    pub complete: i64,
    pub total: i64,
    pub solid: i64,
    pub next_part: Option<KlLearnStudyNextPart>,
    pub lessons: Vec<KlLearnStudyLesson>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlLearnCourseInput {
    pub id: String,
    pub topic: String,
    pub state: String,
    pub error: String,
    pub build_note: String,
    pub next_lesson: Option<String>,
    pub studyable: bool,
    pub part: i64,
    pub parts: i64,
    pub lessons: i64,
    pub complete: i64,
    pub flagged: i64,
}

fn item(id: &str, title: impl Into<String>) -> KlLearnNavItem {
    KlLearnNavItem {
        id: id.into(),
        title: title.into(),
        ..Default::default()
    }
}

fn non_empty(s: &Option<String>) -> Option<&str> {
    s.as_deref().filter(|s| !s.is_empty())
}

#[uniffi::export]
pub fn kl_learn_build_study_nav(input: KlLearnStudyInput) -> KlLearnNavModel {
    let mut sections = vec![KlLearnNavSection {
        id: "progress".into(),
        items: vec![KlLearnNavItem {
            disabled: true,
            ..item(
                "progress",
                format!(
                    "{} of {} complete · {} solid",
                    input.complete, input.total, input.solid
                ),
            )
        }],
        ..Default::default()
    }];

    if let Some(np) = &input.next_part {
        let mut items = Vec::new();
        match np.state.as_str() {
            "ready" => {
                let prefix = np
                    .error
                    .as_ref()
                    .map(|e| format!("{e} · "))
                    .unwrap_or_default();
                items.push(KlLearnNavItem {
                    subtitle: Some(format!(
                        "{prefix}Its outline starts on its own when you reach the last unit."
                    )),
                    icon: Some("play".into()),
                    disabled: np.plan_pending,
                    ..item(
                        PLAN_NEXT_ITEM,
                        if np.plan_pending {
                            "Starting…".to_string()
                        } else {
                            format!("Plan part {} now", np.part)
                        },
                    )
                });
            }
            "scoping" => items.push(KlLearnNavItem {
                disabled: true,
                ..item(
                    SCOPING_ITEM,
                    "Drafting its outline from how you\u{2019}re doing…",
                )
            }),
            "outline_ready" => items.push(KlLearnNavItem {
                icon: Some("edit".into()),
                href: Some(format!("/learn/{}?review=1", np.course_id)),
                ..item(REVIEW_ITEM, "Review its outline")
            }),
            _ => {}
        }
        if np.building && np.state != "scoping" {
            let note = non_empty(&np.build_note)
                .map(|n| format!(" · {n}"))
                .unwrap_or_default();
            items.push(KlLearnNavItem {
                disabled: true,
                ..item(
                    BUILDING_ITEM,
                    format!("Building{note}. Keep studying meanwhile."),
                )
            });
        }
        if np.building {
            items.push(KlLearnNavItem {
                icon: Some("pause".into()),
                disabled: np.stop_pending,
                ..item(STOP_BUILD_ITEM, "Stop building it")
            });
        }
        if let Some(err) = non_empty(&np.action_error) {
            items.push(KlLearnNavItem {
                status: Some("blocked".into()),
                disabled: true,
                ..item(NEXT_ERROR_ITEM, err)
            });
        }
        let part_title = non_empty(&np.title)
            .map(|t| format!(" · {t}"))
            .unwrap_or_default();
        sections.push(KlLearnNavSection {
            id: "next-part".into(),
            title: Some(format!("Part {} of {}{part_title}", np.part, np.parts)),
            items,
            ..Default::default()
        });
    }

    let mut units: Vec<&str> = Vec::new();
    for lesson in &input.lessons {
        if !units.contains(&lesson.unit.as_str()) {
            units.push(&lesson.unit);
        }
    }
    for unit in units {
        let items = input
            .lessons
            .iter()
            .filter(|l| l.unit == unit)
            .map(|lesson| {
                let mut it = item(&lesson.key, lesson.title.clone());
                if lesson.done {
                    it.icon = Some("check".into());
                }
                if lesson.status == "flagged" {
                    it.status = Some("human".into());
                    it.subtitle = Some("Flagged: see reviewer note".into());
                }
                if lesson.status == "known" {
                    it.subtitle = Some("You know this".into());
                    it.disabled = true;
                }
                it
            })
            .collect();
        sections.push(KlLearnNavSection {
            id: format!("unit:{unit}"),
            title: Some(unit.to_string()),
            items,
            ..Default::default()
        });
    }

    KlLearnNavModel {
        id: STUDY_NAV_ID.into(),
        title: input.topic,
        sections,
    }
}

/// Sections of the courses index navigator. `courses` is already filtered by the search text;
/// `search_empty` is whether the trimmed search is empty.
#[uniffi::export]
pub fn kl_learn_build_courses_nav(
    courses: Vec<KlLearnCourseInput>,
    all_courses_empty: bool,
    search_empty: bool,
    loading: bool,
    error: Option<String>,
) -> Vec<KlLearnNavSection> {
    if loading && all_courses_empty {
        return vec![KlLearnNavSection {
            id: "loading".into(),
            empty_text: Some("Loading modules\u{2026}".into()),
            ..Default::default()
        }];
    }
    if let Some(err) = non_empty(&error).filter(|_| all_courses_empty) {
        return vec![KlLearnNavSection {
            id: "error".into(),
            items: vec![KlLearnNavItem {
                subtitle: Some(err.to_string()),
                icon: Some("refresh".into()),
                ..item(RETRY_COURSES_ITEM, "Couldn\u{2019}t load modules")
            }],
            ..Default::default()
        }];
    }

    let (ready, in_progress): (Vec<_>, Vec<_>) = courses.iter().partition(|c| c.studyable);
    let mut built = Vec::new();

    if !in_progress.is_empty() {
        let items = in_progress
            .iter()
            .map(|c| {
                let sub = if c.state == "failed" && !c.error.is_empty() {
                    c.error.clone()
                } else if !c.build_note.is_empty() {
                    c.build_note.clone()
                } else {
                    state_label(&c.state)
                };
                let tone = match c.state.as_str() {
                    "outline_ready" => "human",
                    "failed" | "stopped" => "blocked",
                    s if course_building(s) => "done",
                    _ => "neutral",
                };
                KlLearnNavItem {
                    subtitle: Some(sub),
                    status: Some(tone.into()),
                    href: Some(format!("/learn/{}", c.id)),
                    course_menu: true,
                    ..item(&c.id, c.topic.clone())
                }
            })
            .collect();
        built.push(KlLearnNavSection {
            id: "in-progress".into(),
            title: Some("In progress".into()),
            items,
            badge_text: Some(in_progress.len().to_string()),
            ..Default::default()
        });
    }

    if !ready.is_empty() {
        let items = ready
            .iter()
            .map(|c| {
                let sub = match non_empty(&c.next_lesson) {
                    Some(next) => Some(next.to_string()),
                    None if c.parts > c.part + 1 || c.state != "ready" => {
                        Some("Built parts done".into())
                    }
                    None if c.lessons > 0 && c.complete >= c.lessons => Some("Finished".into()),
                    None => None,
                };
                let tone = if c.flagged > 0 {
                    Some("human")
                } else if c.state != "ready" {
                    Some("accent")
                } else {
                    None
                };
                KlLearnNavItem {
                    subtitle: sub,
                    icon: Some("learn".into()),
                    status: tone.map(String::from),
                    trailing: (c.lessons > 0).then(|| format!("{}/{}", c.complete, c.lessons)),
                    href: Some(format!("/learn/{}", c.id)),
                    course_menu: true,
                    ..item(&c.id, c.topic.clone())
                }
            })
            .collect();
        built.push(KlLearnNavSection {
            id: "modules".into(),
            title: Some("Modules".into()),
            items,
            badge_text: Some(ready.len().to_string()),
            ..Default::default()
        });
    }

    if built.is_empty() {
        built.push(KlLearnNavSection {
            id: "empty".into(),
            empty_text: Some(
                if search_empty {
                    "No modules yet."
                } else {
                    "No modules match."
                }
                .into(),
            ),
            ..Default::default()
        });
    }
    built
}

#[cfg(test)]
mod tests {
    use super::*;

    fn course(id: &str, state: &str, studyable: bool) -> KlLearnCourseInput {
        KlLearnCourseInput {
            id: id.into(),
            topic: format!("T {id}"),
            state: state.into(),
            error: String::new(),
            build_note: String::new(),
            next_lesson: None,
            studyable,
            part: 0,
            parts: 1,
            lessons: 4,
            complete: 4,
            flagged: 0,
        }
    }

    #[test]
    fn study_nav_ready_next_part_and_units() {
        let m = kl_learn_build_study_nav(KlLearnStudyInput {
            topic: "Rust".into(),
            complete: 1,
            total: 3,
            solid: 0,
            next_part: Some(KlLearnStudyNextPart {
                part: 2,
                parts: 3,
                title: Some("Async".into()),
                state: "ready".into(),
                building: false,
                error: Some("boom".into()),
                build_note: None,
                plan_pending: false,
                stop_pending: false,
                action_error: None,
                course_id: "c1".into(),
            }),
            lessons: vec![
                KlLearnStudyLesson {
                    key: "a".into(),
                    title: "A".into(),
                    unit: "U1".into(),
                    done: true,
                    status: "flagged".into(),
                },
                KlLearnStudyLesson {
                    key: "b".into(),
                    title: "B".into(),
                    unit: "U2".into(),
                    done: false,
                    status: "known".into(),
                },
                KlLearnStudyLesson {
                    key: "c".into(),
                    title: "C".into(),
                    unit: "U1".into(),
                    done: false,
                    status: "new".into(),
                },
            ],
        });
        assert_eq!(m.sections[0].items[0].title, "1 of 3 complete · 0 solid");
        assert_eq!(m.sections[1].title.as_deref(), Some("Part 2 of 3 · Async"));
        let plan = &m.sections[1].items[0];
        assert_eq!(plan.title, "Plan part 2 now");
        assert!(
            plan.subtitle
                .as_deref()
                .unwrap()
                .starts_with("boom · Its outline")
        );
        assert_eq!(m.sections[2].id, "unit:U1");
        assert_eq!(m.sections[2].items.len(), 2);
        assert_eq!(m.sections[2].items[0].status.as_deref(), Some("human"));
        assert_eq!(m.sections[2].items[0].icon.as_deref(), Some("check"));
        assert!(m.sections[3].items[0].disabled);
    }

    #[test]
    fn study_nav_building_items() {
        let m = kl_learn_build_study_nav(KlLearnStudyInput {
            topic: "x".into(),
            complete: 0,
            total: 0,
            solid: 0,
            next_part: Some(KlLearnStudyNextPart {
                part: 2,
                parts: 2,
                title: None,
                state: "authoring".into(),
                building: true,
                error: None,
                build_note: Some("3/5".into()),
                plan_pending: false,
                stop_pending: true,
                action_error: Some("nope".into()),
                course_id: "c".into(),
            }),
            lessons: vec![],
        });
        let ids: Vec<_> = m.sections[1].items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["building", "stop-build", "next-error"]);
        assert_eq!(
            m.sections[1].items[0].title,
            "Building · 3/5. Keep studying meanwhile."
        );
        assert!(m.sections[1].items[1].disabled);
    }

    #[test]
    fn courses_nav_sections() {
        let mut ready = course("r", "ready", true);
        ready.flagged = 1;
        ready.next_lesson = Some("Next up".into());
        let mut failed = course("f", "failed", false);
        failed.error = "bad".into();
        let s = kl_learn_build_courses_nav(vec![ready, failed], false, true, false, None);
        assert_eq!(s[0].id, "in-progress");
        assert_eq!(s[0].items[0].subtitle.as_deref(), Some("bad"));
        assert_eq!(s[0].items[0].status.as_deref(), Some("blocked"));
        assert_eq!(s[1].items[0].trailing.as_deref(), Some("4/4"));
        assert_eq!(s[1].items[0].subtitle.as_deref(), Some("Next up"));
        assert_eq!(s[1].items[0].status.as_deref(), Some("human"));
        assert_eq!(s[1].badge_text.as_deref(), Some("1"));
    }

    #[test]
    fn courses_nav_empty_loading_error() {
        assert_eq!(
            kl_learn_build_courses_nav(vec![], true, true, true, None)[0].id,
            "loading"
        );
        let e = kl_learn_build_courses_nav(vec![], true, true, false, Some("x".into()));
        assert_eq!(e[0].items[0].id, "retry");
        let none = kl_learn_build_courses_nav(vec![], false, false, false, None);
        assert_eq!(none[0].empty_text.as_deref(), Some("No modules match."));
        let yet = kl_learn_build_courses_nav(vec![], false, true, false, None);
        assert_eq!(yet[0].empty_text.as_deref(), Some("No modules yet."));
    }
}
