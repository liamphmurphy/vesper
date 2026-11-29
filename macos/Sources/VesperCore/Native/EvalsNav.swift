import Foundation

/// Pure `NavModel` builder and `NativeCommand` parser for the Agent Eval Studio (`/evals`).
public enum EvalsNav: Sendable {
    public static let navId = "evals"
    public static let searchId = "evals.search"
    public static let tabPickerId = "evals.tab"
    public static let newSuiteActionId = "evals.new_suite"
    public static let refreshActionId = "evals.refresh"
    public static let runSuiteMenuId = "evals.run_suite"
    public static let deleteSuiteMenuId = "evals.delete_suite"
    public static let suitePrefix = "suite:"

    public enum StudioTab: String, CaseIterable, Sendable, Equatable, Hashable {
        case cases
        case runs
        case compare

        public var label: String {
            switch self {
            case .cases: return "Cases"
            case .runs: return "Runs"
            case .compare: return "Compare"
            }
        }
    }

    public enum Action: Sendable, Equatable {
        case newSuite
        case refresh
        case search(String)
        case selectTab(StudioTab)
        case selectSuite(id: String)
        case runSuite(id: String)
        case deleteSuite(id: String)
    }

    public static func navModel(
        suites: [EvalSuite],
        selectedSuiteId: String?,
        activeTab: StudioTab,
        search: String = "",
        loading: Bool = false
    ) -> NavModel {
        let trimmed = search.trimmingCharacters(in: .whitespacesAndNewlines)
        let needle = trimmed.lowercased()
        let filteredSuites = needle.isEmpty ? suites : suites.filter { suite in
            suite.name.lowercased().contains(needle)
                || suite.description.lowercased().contains(needle)
        }

        let suiteItems: [NavItem] = filteredSuites.map { suite in
            let sub: String? = {
                if !suite.updatedAt.isEmpty {
                    return APIDate.timeline(suite.updatedAt)
                }
                return suite.description.isEmpty ? nil : suite.description
            }()
            return NavItem(
                id: "\(suitePrefix)\(suite.id)",
                title: suite.name.isEmpty ? "Untitled Suite" : suite.name,
                subtitle: sub,
                icon: "flask",
                trailing: "\(suite.cases.count)",
                contextMenu: [
                    MenuItem(id: runSuiteMenuId, label: "Run Benchmark", icon: "play"),
                    MenuItem(id: deleteSuiteMenuId, label: "Delete Suite\u{2026}", icon: "trash", destructive: true),
                ]
            )
        }

        let emptyText: String = {
            if loading && suites.isEmpty { return "Loading\u{2026}" }
            return trimmed.isEmpty ? "No eval suites yet." : "No matching suites."
        }()

        return NavModel(
            id: navId,
            title: "Eval Studio",
            actions: [
                NavAction(id: refreshActionId, label: "Refresh", icon: "refresh"),
                NavAction(id: newSuiteActionId, label: "New Suite", icon: "plus", accent: true),
            ],
            picker: NavPicker(
                id: tabPickerId,
                value: activeTab.rawValue,
                options: StudioTab.allCases.map { NavPickerOption(value: $0.rawValue, label: $0.label) }
            ),
            search: NavSearch(id: searchId, placeholder: "Filter suites\u{2026}", value: search),
            sections: [
                NavSection(
                    id: "suites",
                    title: "Eval Suites",
                    items: suiteItems,
                    badge: filteredSuites.isEmpty ? nil : NavBadge(text: "\(filteredSuites.count)"),
                    emptyText: emptyText
                ),
            ],
            selectedId: selectedSuiteId.map { "\(suitePrefix)\($0)" }
        )
    }

    public static func action(for command: NativeCommand) -> Action? {
        switch command {
        case .navAction(navId, newSuiteActionId, _, _):
            return .newSuite
        case .navAction(navId, refreshActionId, _, _):
            return .refresh
        case .navAction(navId, runSuiteMenuId, let itemId?, _):
            guard itemId.hasPrefix(suitePrefix) else { return nil }
            return .runSuite(id: String(itemId.dropFirst(suitePrefix.count)))
        case .navAction(navId, deleteSuiteMenuId, let itemId?, _):
            guard itemId.hasPrefix(suitePrefix) else { return nil }
            return .deleteSuite(id: String(itemId.dropFirst(suitePrefix.count)))
        case .navPicker(navId, tabPickerId, let value):
            return StudioTab(rawValue: value).map(Action.selectTab)
        case .navSearch(navId, searchId, let value):
            return .search(value)
        case .navActivate(navId, let itemId, _):
            guard itemId.hasPrefix(suitePrefix) else { return nil }
            return .selectSuite(id: String(itemId.dropFirst(suitePrefix.count)))
        default:
            return nil
        }
    }
}
