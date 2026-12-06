import Foundation

// MARK: - Queue Scope

/// Queue filter scopes for the PR Review Workbench.
public enum PRQueueScope: String, CaseIterable, Codable, Sendable, Equatable, Hashable, Identifiable {
    case all
    case reviewRequested = "review_requested"
    case authored
    case failingCI = "failing_ci"

    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .all: "All Open"
        case .reviewRequested: "Review Requested"
        case .authored: "Authored"
        case .failingCI: "Failing CI"
        }
    }

    public var shortLabel: String {
        switch self {
        case .all: "All"
        case .reviewRequested: "To Review"
        case .authored: "Authored"
        case .failingCI: "Failing CI"
        }
    }

    public var icon: String {
        switch self {
        case .all: "tray.full"
        case .reviewRequested: "eye"
        case .authored: "person"
        case .failingCI: "xmark.octagon"
        }
    }

    /// Scope query parameter accepted by `GET /api/v1/github/prs`.
    /// `failing_ci` fetches `"all"` and filters client-side so counts stay accurate.
    public var apiScope: String {
        switch self {
        case .all, .failingCI: "all"
        case .reviewRequested: "review_requested"
        case .authored: "authored"
        }
    }
}

// MARK: - Inline Annotation Buckets & Metadata

/// Annotations pinned to a single diff line inside a file.
public struct PRLineAnnotationBucket: Sendable, Equatable {
    public var suggestions: [PRReviewCommentRecord]
    public var draftComments: [PRReviewCommentRecord]
    public var threads: [PRReviewThreadItem]

    public var isEmpty: Bool {
        suggestions.isEmpty && draftComments.isEmpty && threads.isEmpty
    }

    public var totalCount: Int {
        suggestions.count + draftComments.count + threads.count
    }

    public init(
        suggestions: [PRReviewCommentRecord] = [],
        draftComments: [PRReviewCommentRecord] = [],
        threads: [PRReviewThreadItem] = []
    ) {
        self.suggestions = suggestions
        self.draftComments = draftComments
        self.threads = threads
    }

    /// Returns a filtered bucket matching a specific diff side (`"LEFT"` or `"RIGHT"`).
    public func matching(side: String) -> PRLineAnnotationBucket {
        let normalized = side.uppercased() == "LEFT" ? "LEFT" : "RIGHT"
        return PRLineAnnotationBucket(
            suggestions: suggestions.filter { ($0.side.isEmpty ? "RIGHT" : $0.side.uppercased()) == normalized },
            draftComments: draftComments.filter { ($0.side.isEmpty ? "RIGHT" : $0.side.uppercased()) == normalized },
            threads: threads.filter { ($0.side.isEmpty ? "RIGHT" : $0.side.uppercased()) == normalized }
        )
    }
}

/// Display metadata for a 4-angle AI pre-review perspective.
public struct PRAngleMeta: Sendable, Equatable, Hashable {
    public var id: String
    public var label: String
    public var shortLabel: String
    public var symbol: String
    public var tone: String

    public init(id: String, label: String, shortLabel: String, symbol: String, tone: String) {
        self.id = id
        self.label = label
        self.shortLabel = shortLabel
        self.symbol = symbol
        self.tone = tone
    }
}

/// Display metadata for an AI pre-review finding severity.
public struct PRSeverityMeta: Sendable, Equatable, Hashable {
    public var id: String
    public var label: String
    public var symbol: String
    public var tone: String
    public var rank: Int

    public init(id: String, label: String, symbol: String, tone: String, rank: Int) {
        self.id = id
        self.label = label
        self.symbol = symbol
        self.tone = tone
        self.rank = rank
    }
}

// MARK: - Pure Logic

public enum PRWorkbenchLogic: Sendable {
    public static let defaultAngles: [String] = ["correctness", "security", "migrations_perf", "tests"]

    /// Filters and deterministically sorts PR queue items by scope and optional search text.
    public static func filterAndSort(
        _ items: [WorkbenchPRItem],
        scope: PRQueueScope,
        search: String = ""
    ) -> [WorkbenchPRItem] {
        let needle = search.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let filtered = items.filter { item in
            switch scope {
            case .all:
                break
            case .reviewRequested:
                guard item.reviewRequested else { return false }
            case .authored:
                guard item.authored else { return false }
            case .failingCI:
                guard item.ciState.lowercased() == "failing" else { return false }
            }
            guard !needle.isEmpty else { return true }
            return item.title.lowercased().contains(needle)
                || item.repository.lowercased().contains(needle)
                || item.authorLogin.lowercased().contains(needle)
                || item.headRef.lowercased().contains(needle)
                || "#\(item.number)".contains(needle)
        }

        return filtered.sorted { a, b in
            let pa = a.localReviewStatus == "pending_approval" ? 0 : 1
            let pb = b.localReviewStatus == "pending_approval" ? 0 : 1
            if pa != pb { return pa < pb }

            let ta = APIDate.epoch(a.updatedAt)
            let tb = APIDate.epoch(b.updatedAt)
            if ta != tb { return ta > tb }
            return a.id < b.id
        }
    }

    /// Parses `"owner/repo"` or a GitHub HTTPS/SSH repository URL into `(owner, repo)`.
    public static func parseRepoOwnerAndName(_ repository: String) -> (owner: String, repo: String)? {
        var cleaned = repository.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleaned.isEmpty else { return nil }

        if cleaned.hasPrefix("https://github.com/") {
            cleaned = String(cleaned.dropFirst("https://github.com/".count))
        } else if cleaned.hasPrefix("http://github.com/") {
            cleaned = String(cleaned.dropFirst("http://github.com/".count))
        } else if cleaned.hasPrefix("git@github.com:") {
            cleaned = String(cleaned.dropFirst("git@github.com:".count))
        }

        while cleaned.hasSuffix("/") {
            cleaned.removeLast()
        }
        if cleaned.hasSuffix(".git") {
            cleaned = String(cleaned.dropLast(4))
        }
        if let hash = cleaned.firstIndex(of: "#") {
            cleaned = String(cleaned[..<hash])
        }

        let parts = cleaned.split(separator: "/", omittingEmptySubsequences: true)
        guard parts.count >= 2 else { return nil }
        let owner = String(parts[0]).trimmingCharacters(in: .whitespacesAndNewlines)
        let repo = String(parts[1]).trimmingCharacters(in: .whitespacesAndNewlines)
        guard !owner.isEmpty, !repo.isEmpty else { return nil }
        return (owner: owner, repo: repo)
    }

    /// Canonical native route path for one pull request (`/prs/:owner/:repo/:number`).
    public static func prRoutePath(owner: String, repo: String, number: Int) -> String {
        "/prs/\(owner)/\(repo)/\(number)"
    }

    /// Converts a GitHub pull request web URL (`https://github.com/owner/repo/pull/123...`)
    /// into its native PR Review Workbench path (`/prs/owner/repo/123`).
    public static func workbenchPath(fromGitHubURL url: URL) -> String? {
        guard let host = url.host?.lowercased(), host == "github.com" || host == "www.github.com" else {
            return nil
        }
        let parts = url.pathComponents.filter { $0 != "/" }
        guard parts.count >= 4,
              parts[2].lowercased() == "pull",
              let num = Int(parts[3]), num > 0
        else {
            return nil
        }
        return prRoutePath(owner: parts[0], repo: parts[1], number: num)
    }

    /// Destination for an external `http(s)` URL clicked inside Vesper.
    public enum ExternalLinkDestination: Equatable, Sendable {
        case prWorkbench(path: String)
        case vesperBrowser(URL)
        case systemBrowser(URL)
    }

    /// Resolves where an external `http(s)` URL should open based on user preferences and modifiers.
    /// Holding Option always opens in the system browser. Otherwise GitHub PR URLs route to the
    /// PR Review Workbench when enabled, falling back to Vesper's internal Browser or the system browser.
    public static func resolveExternalURL(
        _ url: URL,
        openPRsInWorkbench: Bool,
        openLinksInBrowser: Bool,
        optionHeld: Bool = false
    ) -> ExternalLinkDestination {
        if optionHeld {
            return .systemBrowser(url)
        }
        if openPRsInWorkbench, let prPath = workbenchPath(fromGitHubURL: url) {
            return .prWorkbench(path: prPath)
        }
        if openLinksInBrowser {
            return .vesperBrowser(url)
        }
        return .systemBrowser(url)
    }

    /// Groups AI pre-review suggestions, draft/promoted inline comments, and GitHub review threads
    /// by line number for one file path. Dismissed comments are excluded.
    public static func inlineAnnotations(
        for path: String,
        draftComments: [PRReviewCommentRecord],
        ghThreads: [PRReviewThreadItem]
    ) -> [Int: PRLineAnnotationBucket] {
        let target = normalizePath(path)
        var buckets: [Int: PRLineAnnotationBucket] = [:]

        for comment in draftComments {
            guard normalizePath(comment.path) == target else { continue }
            let status = comment.status.lowercased()
            guard status != "dismissed" else { continue }
            let line = max(1, comment.line)
            var bucket = buckets[line] ?? PRLineAnnotationBucket()
            if status == "suggested" {
                bucket.suggestions.append(comment)
            } else {
                bucket.draftComments.append(comment)
            }
            buckets[line] = bucket
        }

        for thread in ghThreads {
            guard normalizePath(thread.path) == target else { continue }
            let line = max(1, thread.line)
            var bucket = buckets[line] ?? PRLineAnnotationBucket()
            bucket.threads.append(thread)
            buckets[line] = bucket
        }

        // Sort suggestions by severity rank (blocker -> warning -> suggestion -> nit).
        for (line, var bucket) in buckets {
            if bucket.suggestions.count > 1 {
                bucket.suggestions.sort { a, b in
                    let ra = severityMeta(a.severity).rank
                    let rb = severityMeta(b.severity).rank
                    if ra != rb { return ra < rb }
                    return a.id < b.id
                }
                buckets[line] = bucket
            }
        }

        return buckets
    }

    /// Counts suggestions, active draft/promoted comments, and unresolved GitHub threads for one file.
    public static func fileAnnotationCounts(
        for path: String,
        comments: [PRReviewCommentRecord],
        threads: [PRReviewThreadItem]
    ) -> (suggestions: Int, drafts: Int, unresolvedThreads: Int) {
        let target = normalizePath(path)
        var suggestions = 0
        var drafts = 0
        for c in comments where normalizePath(c.path) == target {
            switch c.status.lowercased() {
            case "suggested": suggestions += 1
            case "draft", "promoted": drafts += 1
            default: break
            }
        }
        let unresolvedThreads = threads.filter { normalizePath($0.path) == target && !$0.resolved }.count
        return (suggestions, drafts, unresolvedThreads)
    }

    /// Human-readable metadata, SF Symbol, and tone for a pre-review angle.
    public static func angleMeta(_ angle: String) -> PRAngleMeta {
        switch angle.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "correctness":
            return PRAngleMeta(
                id: "correctness",
                label: "Correctness",
                shortLabel: "Correctness",
                symbol: "checkmark.seal",
                tone: "review"
            )
        case "security":
            return PRAngleMeta(
                id: "security",
                label: "Security",
                shortLabel: "Security",
                symbol: "lock.shield",
                tone: "blocked"
            )
        case "migrations_perf":
            return PRAngleMeta(
                id: "migrations_perf",
                label: "Migrations & Perf",
                shortLabel: "Migrations/Perf",
                symbol: "gauge.with.dots.needle.67percent",
                tone: "human"
            )
        case "tests":
            return PRAngleMeta(
                id: "tests",
                label: "Tests",
                shortLabel: "Tests",
                symbol: "testtube.2",
                tone: "done"
            )
        default:
            let cleaned = angle.trimmingCharacters(in: .whitespacesAndNewlines)
            let label = cleaned.isEmpty ? "General" : cleaned.replacingOccurrences(of: "_", with: " ").capitalized
            return PRAngleMeta(
                id: cleaned.lowercased(),
                label: label,
                shortLabel: label,
                symbol: "sparkles",
                tone: "neutral"
            )
        }
    }

    /// Human-readable metadata, SF Symbol, tone, and sort rank for a finding severity.
    public static func severityMeta(_ severity: String) -> PRSeverityMeta {
        switch severity.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "blocker":
            return PRSeverityMeta(
                id: "blocker",
                label: "Blocker",
                symbol: "exclamationmark.octagon.fill",
                tone: "blocked",
                rank: 0
            )
        case "warning":
            return PRSeverityMeta(
                id: "warning",
                label: "Warning",
                symbol: "exclamationmark.triangle.fill",
                tone: "human",
                rank: 1
            )
        case "suggestion":
            return PRSeverityMeta(
                id: "suggestion",
                label: "Suggestion",
                symbol: "lightbulb.fill",
                tone: "review",
                rank: 2
            )
        case "nit":
            return PRSeverityMeta(
                id: "nit",
                label: "Nit",
                symbol: "sparkles",
                tone: "neutral",
                rank: 3
            )
        default:
            return PRSeverityMeta(
                id: severity.lowercased(),
                label: "Note",
                symbol: "info.circle",
                tone: "neutral",
                rank: 4
            )
        }
    }

    /// True if a GitHub check run conclusion represents a failure.
    public static func isCheckFailure(_ conclusion: String) -> Bool {
        switch conclusion.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "failure", "timed_out", "action_required", "startup_failure":
            return true
        default:
            return false
        }
    }

    /// Maps a PR CI state (`"passing"`, `"failing"`, `"pending"`, `"unknown"`) to a shell `Tone`.
    public static func ciTone(_ state: String) -> Tone {
        switch state.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "passing", "success": .done
        case "failing", "failure", "error": .blocked
        case "pending", "in_progress", "queued": .human
        default: .neutral
        }
    }

    /// Human-readable label for a GitHub review submission event.
    public static func reviewEventLabel(_ event: String) -> String {
        switch event.trimmingCharacters(in: .whitespacesAndNewlines).uppercased() {
        case "APPROVE": "Approve"
        case "REQUEST_CHANGES": "Request Changes"
        default: "Comment"
        }
    }

    private static func normalizePath(_ path: String) -> String {
        var out = path.trimmingCharacters(in: .whitespacesAndNewlines)
        while out.hasPrefix("./") {
            out.removeFirst(2)
        }
        while out.hasPrefix("/") {
            out.removeFirst()
        }
        return out
    }
}

// MARK: - Sidebar NavModel Builder

/// Sidebar actions emitted by `PRWorkbenchNav`.
public enum PRWorkbenchNavAction: Sendable, Equatable {
    case selectScope(PRQueueScope)
    case updateSearch(String)
    case refresh
    case backToQueue
    case openPR(owner: String, repo: String, number: Int, newTab: Bool)
    case selectFile(String)
}

public enum PRWorkbenchNav: Sendable {
    public static let navId = "pr-workbench"
    public static let scopePickerId = "pr-scope"
    public static let searchId = "pr-search"
    public static let refreshActionId = "pr-refresh"
    public static let backToQueueId = "pr:back"
    public static let prItemPrefix = "pr:"
    public static let fileItemPrefix = "file:"

    public static func prNavId(owner: String, repo: String, number: Int) -> String {
        "\(prItemPrefix)\(owner)/\(repo)#\(number)"
    }

    public static func fileNavId(_ path: String) -> String {
        "\(fileItemPrefix)\(path)"
    }

    /// Builds the left sidebar `NavModel` for either the PR queue (`/prs`) or an open PR (`/prs/:owner/:repo/:number`).
    public static func navModel(
        items: [WorkbenchPRItem],
        scope: PRQueueScope,
        search: String = "",
        selectedPR: PRDetail? = nil,
        activeComments: [PRReviewCommentRecord] = [],
        selectedFilePath: String? = nil,
        guide: PRReviewGuide? = nil
    ) -> NavModel {
        let refreshAction = NavAction(id: refreshActionId, label: "Refresh", icon: "refresh")

        if let pr = selectedPR {
            let backSection = NavSection(
                id: "pr-nav",
                items: [
                    NavItem(
                        id: backToQueueId,
                        title: "All Pull Requests",
                        subtitle: "\(pr.repository)#\(pr.number)",
                        icon: "arrow-left",
                        href: "/prs"
                    )
                ]
            )

            let fileItems: [NavItem] = PRGuideLogic.readingOrder(pr.files, guide: guide).map { file in
                let counts = PRWorkbenchLogic.fileAnnotationCounts(
                    for: file.filename,
                    comments: activeComments,
                    threads: pr.threads
                )
                let totalAnnotations = counts.suggestions + counts.drafts + counts.unresolvedThreads
                let view = PRGuideLogic.file(file.filename, in: guide)?.view
                // A file that changed since it was viewed says so ahead of its
                // annotation count: it is the reason to open the file again.
                let badge: NavBadge? = if view == PRGuideLogic.viewChanged {
                    NavBadge(text: "Changed", tone: .human)
                } else if totalAnnotations > 0 {
                    NavBadge(
                        text: "\(totalAnnotations)",
                        tone: counts.unresolvedThreads > 0 ? .human : (counts.suggestions > 0 ? .accent : .done)
                    )
                } else {
                    nil
                }
                let diffstat = (view == PRGuideLogic.viewViewed ? "\u{2713} " : "") + "+\(file.additions) -\(file.deletions)"
                let dir: String? = {
                    guard let slash = file.filename.lastIndex(of: "/") else { return nil }
                    return String(file.filename[..<slash])
                }()
                let statusTone: Tone = switch file.status.lowercased() {
                case "added": .done
                case "removed": .blocked
                case "renamed": .accent
                default: .neutral
                }
                return NavItem(
                    id: fileNavId(file.filename),
                    title: ChatCodeReviewLogic.baseName(file.filename),
                    subtitle: dir,
                    icon: "file-code",
                    badge: badge,
                    status: statusTone,
                    trailing: diffstat
                )
            }

            let filesSection = NavSection(
                id: "pr-files",
                title: "Changed Files",
                items: fileItems,
                badge: NavBadge(text: "\(pr.files.count)", tone: .neutral),
                emptyText: "No changed files"
            )

            return NavModel(
                id: navId,
                title: "PR #\(pr.number)",
                actions: [refreshAction],
                sections: [backSection, filesSection],
                selectedId: selectedFilePath.map(fileNavId)
            )
        }

        // Queue mode: scope picker + search + PR rows
        let picker = NavPicker(
            id: scopePickerId,
            value: scope.rawValue,
            options: PRQueueScope.allCases.map { sc in
                NavPickerOption(value: sc.rawValue, label: sc.shortLabel, icon: sc.icon)
            }
        )

        let filtered = PRWorkbenchLogic.filterAndSort(items, scope: scope, search: search)
        let prRows: [NavItem] = filtered.map { item in
            let badge: NavBadge? = {
                if item.localReviewStatus == "pending_approval" {
                    return NavBadge(text: "Review", tone: .human)
                }
                if item.unresolvedThreadCount > 0 {
                    return NavBadge(text: "\(item.unresolvedThreadCount)", tone: .accent)
                }
                return nil
            }()
            return NavItem(
                id: prNavId(owner: item.owner, repo: item.repo, number: item.number),
                title: item.title,
                subtitle: "\(item.repository)#\(item.number) · @\(item.authorLogin)",
                icon: item.draft ? "git-pull-request-draft" : "git-pull-request",
                badge: badge,
                status: PRWorkbenchLogic.ciTone(item.ciState),
                trailing: "+\(item.additions) -\(item.deletions)",
                href: PRWorkbenchLogic.prRoutePath(owner: item.owner, repo: item.repo, number: item.number)
            )
        }

        let section = NavSection(
            id: "pr-queue",
            title: scope.label,
            items: prRows,
            badge: NavBadge(text: "\(prRows.count)", tone: .neutral),
            emptyText: search.isEmpty ? "No matching pull requests" : "No PRs match \"\(search)\""
        )

        return NavModel(
            id: navId,
            title: "Pull Requests",
            actions: [refreshAction],
            picker: picker,
            search: NavSearch(id: searchId, placeholder: "Filter PRs\u{2026}", value: search),
            sections: [section],
            selectedId: nil
        )
    }

    /// Translates a shell `NativeCommand` from the sidebar into a typed `PRWorkbenchNavAction`.
    public static func navAction(for command: NativeCommand) -> PRWorkbenchNavAction? {
        switch command {
        case .navPicker(let navigatorId, let pickerId, let value)
            where navigatorId == navId && pickerId == scopePickerId:
            guard let scope = PRQueueScope(rawValue: value) else { return nil }
            return .selectScope(scope)

        case .navSearch(let navigatorId, let searchId, let value)
            where navigatorId == navId && searchId == Self.searchId:
            return .updateSearch(value)

        case .navAction(let navigatorId, let actionId, _, _)
            where navigatorId == navId && actionId == refreshActionId:
            return .refresh

        case .navActivate(let navigatorId, let itemId, let newTab)
            where navigatorId == navId:
            if itemId == backToQueueId {
                return .backToQueue
            }
            if itemId.hasPrefix(fileItemPrefix) {
                return .selectFile(String(itemId.dropFirst(fileItemPrefix.count)))
            }
            if itemId.hasPrefix(prItemPrefix) {
                let raw = String(itemId.dropFirst(prItemPrefix.count))
                guard let hash = raw.lastIndex(of: "#"),
                      let number = Int(raw[raw.index(after: hash)...]),
                      let parsed = PRWorkbenchLogic.parseRepoOwnerAndName(String(raw[..<hash])) else {
                    return nil
                }
                return .openPR(owner: parsed.owner, repo: parsed.repo, number: number, newTab: newTab)
            }
            return nil

        default:
            return nil
        }
    }
}
