import Foundation
import VesperClient

/// The Learn study view's left sidebar navigator model: the course progress,
/// optional next-part status/actions, and lessons grouped by unit.
/// Swift navigation model for Learn.
public enum LearnNav {
    public static let id = "study"
    public static let backAction = "back"
    public static let deleteAction = "delete"
    public static let planNextItem = "plan-next"
    public static let stopBuildItem = "stop-build"
    public static let reviewItem = "review"
    public static let scopingItem = "scoping"
    public static let buildingItem = "building"
    public static let nextErrorItem = "next-error"

    public static func buildStudyModel(
        course: API.Course,
        currentKey: String?,
        planPending: Bool = false,
        stopPending: Bool = false,
        actionError: String? = nil
    ) -> NavModel {
        let summary = course.summary
        let nextPart = shNavLearnNextPartZeroBased(
            state: summary.state.rawValue,
            part: Int64(summary.part),
            parts: Int64(summary.parts)
        ).map { zeroBased -> KlLearnStudyNextPart in
            let parts = course.outline?.parts ?? []
            let index = Int(zeroBased)
            return KlLearnStudyNextPart(
                part: zeroBased + 1,
                parts: Int64(summary.parts),
                title: parts.indices.contains(index) ? parts[index].title : nil,
                state: summary.state.rawValue,
                building: klLearnCourseBuilding(state: summary.state.rawValue),
                error: summary.state == .ready && !summary.error.isEmpty ? summary.error : nil,
                buildNote: summary.buildNote.isEmpty ? nil : summary.buildNote,
                planPending: planPending,
                stopPending: stopPending,
                actionError: actionError,
                courseId: summary.id
            )
        }
        let built = klLearnBuildStudyNav(input: KlLearnStudyInput(
            topic: summary.topic,
            complete: Int64(summary.complete),
            total: Int64(summary.lessons),
            solid: Int64(summary.solid),
            nextPart: nextPart,
            lessons: course.lessons.map {
                KlLearnStudyLesson(
                    key: $0.key,
                    title: $0.title,
                    unit: $0.unitTitle,
                    done: $0.progress != .new || $0.status == .known,
                    status: $0.status.rawValue
                )
            }
        ))
        return NavModel(
            id: built.id,
            title: built.title,
            actions: [
                NavAction(id: backAction, label: "Back to Learn", icon: "chev"),
                NavAction(id: deleteAction, label: "Delete course", icon: "trash"),
            ],
            sections: built.sections.map { navSection($0) },
            selectedId: currentKey
        )
    }

    private static func navSection(_ s: KlLearnNavSection) -> NavSection {
        NavSection(
            id: s.id,
            title: s.title,
            items: s.items.map { i in
                NavItem(
                    id: i.id,
                    title: i.title,
                    subtitle: i.subtitle,
                    icon: i.icon,
                    status: i.status.flatMap(Tone.init(rawValue:)),
                    trailing: i.trailing,
                    href: i.href,
                    disabled: i.disabled ? true : nil,
                    contextMenu: i.courseMenu ? courseContextMenu : nil
                )
            },
            badge: s.badgeText.map { NavBadge(text: $0) },
            emptyText: s.emptyText
        )
    }

    public typealias Action = ShNavLearnStudyAction

    public static func action(for command: NativeCommand, lessonKeys: Set<String>) -> Action? {
        shNavLearnRouteStudyCommand(cmd: command.shNavInput, lessonKeys: Array(lessonKeys))
    }

    // MARK: - Courses index navigator (/learn and /learn/:id build/outline)

    public static let coursesNavId = "learn-courses"
    public static let newCourseAction = "new-course"
    public static let coursesSearchId = "learn-search"
    public static let retryCoursesItem = "retry"
    public static let openNewTabMenu = "open-new-tab"
    public static let copyLinkMenu = "copy-link"

    public static func buildCoursesModel(
        courses: [API.CourseSummary],
        search: String = "",
        selectedId: String? = nil,
        loading: Bool = false,
        error: String? = nil
    ) -> NavModel {
        let filtered = shNavLearnFilterCourses(
            courses: courses.map {
                ShNavLearnCourseFilterInput(topic: $0.topic, nextLesson: $0.nextLesson, buildNote: $0.buildNote)
            },
            search: search
        ).compactMap { courses.indices.contains(Int($0)) ? courses[Int($0)] : nil }

        let sections = klLearnBuildCoursesNav(
            courses: filtered.map {
                KlLearnCourseInput(
                    id: $0.id,
                    topic: $0.topic,
                    state: $0.state.rawValue,
                    error: $0.error,
                    buildNote: $0.buildNote,
                    nextLesson: $0.nextLesson,
                    studyable: $0.studyable,
                    part: Int64($0.part),
                    parts: Int64($0.parts),
                    lessons: Int64($0.lessons),
                    complete: Int64($0.complete),
                    flagged: Int64($0.flagged)
                )
            },
            allCoursesEmpty: courses.isEmpty,
            searchEmpty: search.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
            loading: loading,
            error: error
        )

        return NavModel(
            id: coursesNavId,
            title: "Learn",
            actions: [NavAction(id: newCourseAction, label: "New Learning Module", icon: "plus", accent: true)],
            search: NavSearch(id: coursesSearchId, placeholder: "Filter modules\u{2026}", value: search),
            sections: sections.map { navSection($0) },
            selectedId: selectedId
        )
    }

    private static let courseContextMenu: [MenuItem] = [
        MenuItem(id: openNewTabMenu, label: "Open in New Tab", icon: "external"),
        MenuItem(id: copyLinkMenu, label: "Copy Link", icon: "copy"),
    ]

    public typealias CoursesAction = ShNavLearnCoursesAction

    public static func coursesAction(for command: NativeCommand) -> CoursesAction? {
        shNavLearnRouteCoursesCommand(cmd: command.shNavInput)
    }
}
