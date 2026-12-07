import Foundation
import VesperClient

// MARK: - Queue Scope

/// Queue filter scopes for the PR Review Workbench.
public enum PRQueueScope: String, CaseIterable, Codable, Sendable, Equatable, Hashable, Identifiable {
    case all
    case reviewRequested = "review_requested"
    case authored
    case failingCI = "failing_ci"

    public var id: String { rawValue }

    private var meta: EnPrScopeMeta {
        enPrWbScopeMeta(scope: rawValue)
    }

    public var label: String { meta.label }
    public var shortLabel: String { meta.shortLabel }
    public var icon: String { meta.icon }

    /// Scope query parameter accepted by `GET /api/v1/github/prs`.
    /// `failing_ci` fetches `"all"` and filters client-side so counts stay accurate.
    public var apiScope: String { meta.apiScope }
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
        let resp = enPrWbFilterBucketSide(
            side: side,
            suggestionSides: suggestions.map(\.side),
            draftSides: draftComments.map(\.side),
            threadSides: threads.map(\.side)
        )
        return PRLineAnnotationBucket(
            suggestions: resp.suggestionIndices.compactMap { idx in
                let i = Int(idx)
                return i >= 0 && i < suggestions.count ? suggestions[i] : nil
            },
            draftComments: resp.draftIndices.compactMap { idx in
                let i = Int(idx)
                return i >= 0 && i < draftComments.count ? draftComments[i] : nil
            },
            threads: resp.threadIndices.compactMap { idx in
                let i = Int(idx)
                return i >= 0 && i < threads.count ? threads[i] : nil
            }
        )
    }
}

/// Display metadata for a 4-angle AI pre-review perspective.
public typealias PRAngleMeta = EnPrAngleMeta

/// Display metadata for an AI pre-review finding severity.
public typealias PRSeverityMeta = EnPrSeverityMeta

extension EnPrSeverityMeta {
    public init(id: String, label: String, symbol: String, tone: String, rank: Int) {
        self.init(id: id, label: label, symbol: symbol, tone: tone, rank: Int64(rank))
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
        let indices = enPrWbFilterAndSort(
            items: items.enumerated().map { idx, item in
                EnPrFilterItemInput(
                    index: Int64(idx),
                    id: item.id,
                    title: item.title,
                    repository: item.repository,
                    authorLogin: item.authorLogin,
                    headRef: item.headRef,
                    number: Int64(item.number),
                    ciState: item.ciState,
                    authored: item.authored,
                    reviewRequested: item.reviewRequested,
                    localReviewStatus: item.localReviewStatus,
                    updatedAt: item.updatedAt
                )
            },
            scope: scope.rawValue,
            search: search
        )
        return indices.compactMap { idx in
            let i = Int(idx)
            return i >= 0 && i < items.count ? items[i] : nil
        }
    }

    /// Parses `"owner/repo"` or a GitHub HTTPS/SSH repository URL into `(owner, repo)`.
    public static func parseRepoOwnerAndName(_ repository: String) -> (owner: String, repo: String)? {
        guard let out = enPrWbParseRepoOwnerAndName(repository: repository) else { return nil }
        return (owner: out.owner, repo: out.repo)
    }

    /// Canonical native route path for one pull request (`/prs/:owner/:repo/:number`).
    public static func prRoutePath(owner: String, repo: String, number: Int) -> String {
        enPrWbPrRoutePath(owner: owner, repo: repo, number: Int64(number))
    }

    /// Converts a GitHub pull request web URL (`https://github.com/owner/repo/pull/123...`)
    /// into its native PR Review Workbench path (`/prs/owner/repo/123`).
    public static func workbenchPath(fromGitHubURL url: URL) -> String? {
        enPrWbPathFromGithubUrl(url: url.absoluteString)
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
        let resp = enPrWbResolveExternalUrl(
            url: url.absoluteString,
            openPrsInWorkbench: openPRsInWorkbench,
            openLinksInBrowser: openLinksInBrowser,
            optionHeld: optionHeld
        )
        switch resp.kind {
        case "pr_workbench":
            if let path = resp.path {
                return .prWorkbench(path: path)
            }
            return .systemBrowser(url)
        case "vesper_browser":
            return .vesperBrowser(url)
        default:
            return .systemBrowser(url)
        }
    }

    /// Groups AI pre-review suggestions, draft/promoted inline comments, and GitHub review threads
    /// by line number for one file path. Dismissed comments are excluded.
    public static func inlineAnnotations(
        for path: String,
        draftComments: [PRReviewCommentRecord],
        ghThreads: [PRReviewThreadItem]
    ) -> [Int: PRLineAnnotationBucket] {
        let buckets = enPrWbInlineAnnotations(
            path: path,
            draftComments: draftComments.enumerated().map { idx, c in
                EnPrAnnotationCommentInput(
                    index: Int64(idx),
                    id: c.id,
                    path: c.path,
                    line: Int64(c.line),
                    severity: c.severity,
                    status: c.status
                )
            },
            ghThreads: ghThreads.enumerated().map { idx, t in
                EnPrAnnotationThreadInput(index: Int64(idx), path: t.path, line: Int64(t.line), resolved: t.resolved)
            }
        )
        var out: [Int: PRLineAnnotationBucket] = [:]
        for b in buckets {
            out[Int(b.line)] = PRLineAnnotationBucket(
                suggestions: b.suggestionIndices.compactMap { idx in
                    let i = Int(idx)
                    return i >= 0 && i < draftComments.count ? draftComments[i] : nil
                },
                draftComments: b.draftIndices.compactMap { idx in
                    let i = Int(idx)
                    return i >= 0 && i < draftComments.count ? draftComments[i] : nil
                },
                threads: b.threadIndices.compactMap { idx in
                    let i = Int(idx)
                    return i >= 0 && i < ghThreads.count ? ghThreads[i] : nil
                }
            )
        }
        return out
    }

    /// Counts suggestions, active draft/promoted comments, and unresolved GitHub threads for one file.
    public static func fileAnnotationCounts(
        for path: String,
        comments: [PRReviewCommentRecord],
        threads: [PRReviewThreadItem]
    ) -> (suggestions: Int, drafts: Int, unresolvedThreads: Int) {
        let out = enPrWbFileAnnotationCounts(
            path: path,
            comments: comments.enumerated().map { idx, c in
                EnPrAnnotationCommentInput(
                    index: Int64(idx),
                    id: c.id,
                    path: c.path,
                    line: Int64(c.line),
                    severity: c.severity,
                    status: c.status
                )
            },
            threads: threads.enumerated().map { idx, t in
                EnPrAnnotationThreadInput(index: Int64(idx), path: t.path, line: Int64(t.line), resolved: t.resolved)
            }
        )
        return (Int(out.suggestions), Int(out.drafts), Int(out.unresolvedThreads))
    }

    /// Human-readable metadata, SF Symbol, and tone for a pre-review angle.
    public static func angleMeta(_ angle: String) -> PRAngleMeta {
        enPrWbAngleMeta(angle: angle)
    }

    /// Human-readable metadata, SF Symbol, tone, and sort rank for a finding severity.
    public static func severityMeta(_ severity: String) -> PRSeverityMeta {
        enPrWbSeverityMeta(severity: severity)
    }

    /// True if a GitHub check run conclusion represents a failure.
    public static func isCheckFailure(_ conclusion: String) -> Bool {
        enPrWbIsCheckFailure(conclusion: conclusion)
    }

    /// Maps a PR CI state (`"passing"`, `"failing"`, `"pending"`, `"unknown"`) to a shell `Tone`.
    public static func ciTone(_ state: String) -> Tone {
        Tone(rawValue: enPrWbCiTone(state: state)) ?? .neutral
    }

    /// Human-readable label for a GitHub review submission event.
    public static func reviewEventLabel(_ event: String) -> String {
        enPrWbReviewEventLabel(event: event)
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
        enPrWbPrNavId(owner: owner, repo: repo, number: Int64(number))
    }

    public static func fileNavId(_ path: String) -> String {
        enPrWbFileNavId(path: path)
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
            guard let action = enPrWbParseNavActivate(itemId: itemId) else {
                return nil
            }
            switch action.kind {
            case "back_to_queue":
                return .backToQueue
            case "select_file":
                return action.path.map(PRWorkbenchNavAction.selectFile)
            case "open_pr":
                guard let owner = action.owner, let repo = action.repo, let number = action.number else {
                    return nil
                }
                return .openPR(owner: owner, repo: repo, number: Int(number), newTab: newTab)
            default:
                return nil
            }

        default:
            return nil
        }
    }
}
