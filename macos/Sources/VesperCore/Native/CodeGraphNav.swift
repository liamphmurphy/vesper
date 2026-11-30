import Foundation

/// Pure `NavModel` builder and `NativeCommand` parser for the Visual CodeGraph Explorer (`/codegraph`).
public enum CodeGraphNav: Sendable {
    public static let navId = "codegraph"
    public static let modePickerId = "codegraph.mode"
    public static let searchId = "codegraph.search"
    public static let refreshActionId = "codegraph.refresh"
    public static let addRepoActionId = "codegraph.add_repo"
    public static let removeRepoMenuId = "codegraph.remove_repo"

    public static let repoPrefix = "repo:"
    public static let packagePrefix = "pkg:"
    public static let blastBranchDiffId = "blast:preset:branch-diff"
    public static let blastSelectedPackageId = "blast:preset:selected-package"
    public static let blastFilePrefix = "blast:file:"
    public static let deadLangPrefix = "dead:lang:"

    public enum Mode: String, CaseIterable, Sendable, Equatable, Hashable {
        case architecture
        case blast
        case dead
        case symbols

        public var label: String {
            switch self {
            case .architecture: return "Map"
            case .blast: return "Blast Radius"
            case .dead: return "Dead Code"
            case .symbols: return "Symbols"
            }
        }
    }

    public enum Action: Sendable, Equatable {
        case refresh
        case addRepo
        case selectMode(Mode)
        case search(String)
        case selectRepo(id: String)
        case removeRepo(id: String)
        case selectPackage(id: String)
        case runBlastBranchDiff
        case runBlastSelectedPackage
        case selectBlastFile(path: String)
        case selectDeadLanguage(String)
    }

    public static func navModel(
        repos: [CodeGraphRepo],
        selectedRepoId: String?,
        mode: Mode,
        packages: [CodeGraphPackageNode] = [],
        selectedPackageId: String? = nil,
        pathPrefix: String = "",
        affectedFiles: [BlastImpactFile] = [],
        selectedBlastFile: String? = nil,
        deadSymbols: [CodeGraphDeadSymbol] = [],
        deadLanguageFilter: String = "",
        search: String = "",
        loading: Bool = false
    ) -> NavModel {
        let trimmedSearch = search.trimmingCharacters(in: .whitespacesAndNewlines)
        let needle = trimmedSearch.lowercased()

        // Section 1: Repositories
        let repoItems: [NavItem] = repos.map { repo in
            let isSelected = repo.id == selectedRepoId
            let branchLabel = repo.currentBranch.isEmpty ? repo.defaultBranch : repo.currentBranch
            let shortCommit = repo.commit.isEmpty ? "" : String(repo.commit.prefix(7))
            let subtitle: String? = {
                switch (branchLabel.isEmpty, shortCommit.isEmpty) {
                case (false, false): return "\(branchLabel) · \(shortCommit)"
                case (false, true): return branchLabel
                case (true, false): return shortCommit
                case (true, true): return repo.localPath
                }
            }()
            let trailing = repo.symbolCount > 0 ? "\(repo.symbolCount)" : nil
            let menu: [MenuItem]? = repo.isWatched
                ? [MenuItem(id: removeRepoMenuId, label: "Remove Repo\u{2026}", icon: "trash", destructive: true)]
                : nil

            return NavItem(
                id: "\(repoPrefix)\(repo.id)",
                title: repo.name.isEmpty ? "Repository" : repo.name,
                subtitle: subtitle,
                icon: repo.isWatched ? "folder" : "branch",
                status: isSelected ? .accent : nil,
                trailing: trailing,
                contextMenu: menu
            )
        }

        let reposSection = NavSection(
            id: "repos",
            title: "Repositories",
            items: repoItems,
            badge: repos.isEmpty ? nil : NavBadge(text: "\(repos.count)"),
            emptyText: loading ? "Detecting repositories\u{2026}" : "No repositories found."
        )

        // Section 2: Mode-specific section
        let secondarySection: NavSection
        let selectedNavId: String?

        switch mode {
        case .architecture, .symbols:
            let filtered = packages.filter { node in
                guard !needle.isEmpty else { return true }
                return node.name.lowercased().contains(needle)
                    || node.dir.lowercased().contains(needle)
                    || node.language.lowercased().contains(needle)
            }
            let sorted = filtered.sorted { lhs, rhs in
                if lhs.inCycle != rhs.inCycle { return lhs.inCycle }
                if lhs.symbolCount != rhs.symbolCount { return lhs.symbolCount > rhs.symbolCount }
                return lhs.dir < rhs.dir
            }
            let cycleCount = sorted.filter(\.inCycle).count
            let packageItems: [NavItem] = sorted.map { pkg in
                let langTag = languageBadgeText(pkg.language)
                let sub: String = {
                    if !pathPrefix.isEmpty, pkg.dir.hasPrefix(pathPrefix) {
                        let stripped = String(pkg.dir.dropFirst(pathPrefix.count))
                            .trimmingCharacters(in: CharacterSet(charactersIn: "/"))
                        return stripped.isEmpty ? pkg.dir : stripped
                    }
                    return pkg.dir
                }()
                return NavItem(
                    id: "\(packagePrefix)\(pkg.id)",
                    title: pkg.name,
                    subtitle: sub,
                    icon: languageIcon(pkg.language),
                    badge: langTag.map { NavBadge(text: $0, tone: pkg.inCycle ? .danger : .neutral) },
                    status: pkg.inCycle ? .danger : nil,
                    trailing: "\(pkg.symbolCount)"
                )
            }
            let sectionTitle = pathPrefix.isEmpty ? "Packages" : "Packages (\(pathPrefix))"
            let sectionBadge: NavBadge? = {
                if cycleCount > 0 {
                    return NavBadge(text: "\(cycleCount) cycle\(cycleCount == 1 ? "" : "s")", tone: .danger)
                }
                return sorted.isEmpty ? nil : NavBadge(text: "\(sorted.count)")
            }()
            secondarySection = NavSection(
                id: "packages",
                title: sectionTitle,
                items: packageItems,
                badge: sectionBadge,
                emptyText: loading && packages.isEmpty
                    ? "Indexing packages\u{2026}"
                    : (needle.isEmpty ? "No packages indexed." : "No matching packages.")
            )
            if let selectedPackageId, sorted.contains(where: { $0.id == selectedPackageId }) {
                selectedNavId = "\(packagePrefix)\(selectedPackageId)"
            } else {
                selectedNavId = selectedRepoId.map { "\(repoPrefix)\($0)" }
            }

        case .blast:
            var items: [NavItem] = [
                NavItem(
                    id: blastBranchDiffId,
                    title: "Current Branch Diff vs Default",
                    subtitle: "Analyze modified files vs base branch",
                    icon: "branch",
                    badge: NavBadge(text: "Git", tone: .accent)
                ),
                NavItem(
                    id: blastSelectedPackageId,
                    title: "Selected Package Files",
                    subtitle: selectedPackageId ?? "Select a package on the Map first",
                    icon: "target",
                    disabled: selectedPackageId == nil
                ),
            ]

            let filteredFiles = affectedFiles.filter { f in
                guard !needle.isEmpty else { return true }
                return f.path.lowercased().contains(needle) || f.role.lowercased().contains(needle)
            }
            for file in filteredFiles.prefix(24) {
                let badge: NavBadge = {
                    if file.role == "test" {
                        return NavBadge(text: "Test", tone: .done)
                    }
                    let hopTone: Tone = file.minHop <= 1 ? .danger : .warning
                    return NavBadge(text: "H\(file.minHop)", tone: hopTone)
                }()
                let baseName = (file.path as NSString).lastPathComponent
                items.append(
                    NavItem(
                        id: "\(blastFilePrefix)\(file.path)",
                        title: baseName,
                        subtitle: file.path,
                        icon: file.role == "test" ? "shield" : "code",
                        badge: badge,
                        trailing: "\(file.referenceCount)"
                    )
                )
            }

            secondarySection = NavSection(
                id: "blast-presets",
                title: "Blast Radius Presets",
                items: items,
                badge: affectedFiles.isEmpty ? nil : NavBadge(text: "\(affectedFiles.count)", tone: .warning),
                emptyText: "Run a blast radius scan."
            )
            if let selectedBlastFile {
                selectedNavId = "\(blastFilePrefix)\(selectedBlastFile)"
            } else {
                selectedNavId = selectedRepoId.map { "\(repoPrefix)\($0)" }
            }

        case .dead:
            let goCount = deadSymbols.filter { $0.language.lowercased() == "go" }.count
            let swiftCount = deadSymbols.filter { $0.language.lowercased() == "swift" }.count
            let tsCount = deadSymbols.filter {
                let l = $0.language.lowercased()
                return l == "ts" || l == "js" || l == "typescript"
            }.count
            let allCount = deadSymbols.count

            let rows: [(key: String, label: String, count: Int, icon: String)] = [
                ("all", "All Languages", allCount, "code"),
                ("go", "Go", goCount, "code"),
                ("swift", "Swift", swiftCount, "code"),
                ("ts", "TypeScript", tsCount, "code"),
            ]
            let deadItems: [NavItem] = rows.map { row in
                NavItem(
                    id: "\(deadLangPrefix)\(row.key)",
                    title: row.label,
                    icon: row.icon,
                    badge: row.count > 0 ? NavBadge(text: "\(row.count)", tone: row.key == "all" ? .warning : .neutral) : nil,
                    trailing: "\(row.count)"
                )
            }
            secondarySection = NavSection(
                id: "dead-summary",
                title: "Languages",
                items: deadItems,
                badge: allCount > 0 ? NavBadge(text: "\(allCount)", tone: .warning) : nil,
                emptyText: loading ? "Scanning symbols\u{2026}" : "No unreferenced symbols."
            )
            let activeLang = deadLanguageFilter.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            selectedNavId = "\(deadLangPrefix)\(activeLang.isEmpty ? "all" : activeLang)"
        }

        return NavModel(
            id: navId,
            title: "CodeGraph",
            actions: [
                NavAction(id: refreshActionId, label: "Refresh", icon: "refresh"),
                NavAction(id: addRepoActionId, label: "Add Repo", icon: "plus", accent: true),
            ],
            picker: NavPicker(
                id: modePickerId,
                value: mode.rawValue,
                options: Mode.allCases.map { NavPickerOption(value: $0.rawValue, label: $0.label) }
            ),
            search: NavSearch(
                id: searchId,
                placeholder: "Filter packages or symbols\u{2026}",
                value: search
            ),
            sections: [reposSection, secondarySection],
            selectedId: selectedNavId
        )
    }

    public static func action(for command: NativeCommand) -> Action? {
        switch command {
        case .navAction(navId, refreshActionId, _, _):
            return .refresh
        case .navAction(navId, addRepoActionId, _, _):
            return .addRepo
        case .navAction(navId, removeRepoMenuId, let itemId?, _):
            guard itemId.hasPrefix(repoPrefix) else { return nil }
            return .removeRepo(id: String(itemId.dropFirst(repoPrefix.count)))
        case .navPicker(navId, modePickerId, let value):
            return Mode(rawValue: value).map(Action.selectMode)
        case .navSearch(navId, searchId, let value):
            return .search(value)
        case .navActivate(navId, let itemId, _):
            if itemId.hasPrefix(repoPrefix) {
                return .selectRepo(id: String(itemId.dropFirst(repoPrefix.count)))
            }
            if itemId.hasPrefix(packagePrefix) {
                return .selectPackage(id: String(itemId.dropFirst(packagePrefix.count)))
            }
            if itemId == blastBranchDiffId {
                return .runBlastBranchDiff
            }
            if itemId == blastSelectedPackageId {
                return .runBlastSelectedPackage
            }
            if itemId.hasPrefix(blastFilePrefix) {
                return .selectBlastFile(path: String(itemId.dropFirst(blastFilePrefix.count)))
            }
            if itemId.hasPrefix(deadLangPrefix) {
                let raw = String(itemId.dropFirst(deadLangPrefix.count))
                return .selectDeadLanguage(raw == "all" ? "" : raw)
            }
            return nil
        default:
            return nil
        }
    }

    // MARK: - Helpers

    private static func languageIcon(_ language: String) -> String {
        switch language.lowercased() {
        case "go", "swift", "ts", "js":
            return "code"
        default:
            return "folder"
        }
    }

    private static func languageBadgeText(_ language: String) -> String? {
        switch language.lowercased() {
        case "go": return "Go"
        case "swift": return "Swift"
        case "ts": return "TS"
        case "js": return "JS"
        default: return nil
        }
    }
}
