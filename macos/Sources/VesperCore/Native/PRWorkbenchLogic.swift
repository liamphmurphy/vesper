import Foundation
import VesperClient

// MARK: - Wire Types

private struct WBScopeReq: Encodable {
    let scope: String
}

private struct WBScopeMetaResp: Decodable {
    let label: String
    let shortLabel: String
    let icon: String
    let apiScope: String
}

private struct WBFilterBucketSideReq: Encodable {
    let side: String
    let suggestionSides: [String]
    let draftSides: [String]
    let threadSides: [String]
}

private struct WBFilterBucketSideResp: Decodable {
    let suggestionIndices: [Int]
    let draftIndices: [Int]
    let threadIndices: [Int]
}

private struct WBFilterItemWire: Encodable {
    let index: Int
    let id: String
    let title: String
    let repository: String
    let authorLogin: String
    let headRef: String
    let number: Int
    let ciState: String
    let authored: Bool
    let reviewRequested: Bool
    let localReviewStatus: String
    let updatedAt: String
}

private struct WBFilterAndSortReq: Encodable {
    let items: [WBFilterItemWire]
    let scope: String
    let search: String
}

private struct WBIndicesResp: Decodable {
    let indices: [Int]
}

private struct WBValueReq: Encodable {
    let value: String
}

private struct WBOwnerRepoResp: Decodable {
    let owner: String?
    let repo: String?
}

private struct WBPrRouteReq: Encodable {
    let owner: String
    let repo: String
    let number: Int
}

private struct WBStringResp: Decodable {
    let value: String
}

private struct WBOptStringResp: Decodable {
    let value: String?
}

private struct WBResolveUrlReq: Encodable {
    let url: String
    let openPrsInWorkbench: Bool
    let openLinksInBrowser: Bool
    let optionHeld: Bool
}

private struct WBResolveUrlResp: Decodable {
    let kind: String
    let path: String?
}

private struct WBAnnotationCommentWire: Encodable {
    let index: Int
    let id: String
    let path: String
    let line: Int
    let severity: String
    let status: String
}

private struct WBAnnotationThreadWire: Encodable {
    let index: Int
    let path: String
    let line: Int
    let resolved: Bool
}

private struct WBInlineAnnotationsReq: Encodable {
    let path: String
    let draftComments: [WBAnnotationCommentWire]
    let ghThreads: [WBAnnotationThreadWire]
}

private struct WBLineBucketWire: Decodable {
    let line: Int
    let suggestionIndices: [Int]
    let draftIndices: [Int]
    let threadIndices: [Int]
}

private struct WBInlineAnnotationsResp: Decodable {
    let buckets: [WBLineBucketWire]
}

private struct WBFileAnnotationCountsResp: Decodable {
    let suggestions: Int
    let drafts: Int
    let unresolvedThreads: Int
}

private struct WBAngleMetaResp: Decodable {
    let id: String
    let label: String
    let shortLabel: String
    let symbol: String
    let tone: String
}

private struct WBSeverityMetaResp: Decodable {
    let id: String
    let label: String
    let symbol: String
    let tone: String
    let rank: Int
}

private struct WBBoolResp: Decodable {
    let value: Bool
}

private struct WBNavActivateActionWire: Decodable {
    let kind: String
    let path: String?
    let owner: String?
    let repo: String?
    let number: Int?
}

private struct WBNavActivateResp: Decodable {
    let action: WBNavActivateActionWire?
}

// MARK: - Queue Scope

/// Queue filter scopes for the PR Review Workbench.
public enum PRQueueScope: String, CaseIterable, Codable, Sendable, Equatable, Hashable, Identifiable {
    case all
    case reviewRequested = "review_requested"
    case authored
    case failingCI = "failing_ci"

    public var id: String { rawValue }

    private var meta: WBScopeMetaResp {
        let json = enPrCall(op: "workbench.scope_meta", inputJson: RustBridge.encode(WBScopeReq(scope: rawValue)))
        return RustBridge.decode(WBScopeMetaResp.self, from: json)
            ?? WBScopeMetaResp(label: "All Open", shortLabel: "All", icon: "tray.full", apiScope: "all")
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
        let req = WBFilterBucketSideReq(
            side: side,
            suggestionSides: suggestions.map(\.side),
            draftSides: draftComments.map(\.side),
            threadSides: threads.map(\.side)
        )
        let json = enPrCall(op: "workbench.filter_bucket_side", inputJson: RustBridge.encode(req))
        guard let resp = RustBridge.decode(WBFilterBucketSideResp.self, from: json) else {
            return PRLineAnnotationBucket()
        }
        return PRLineAnnotationBucket(
            suggestions: resp.suggestionIndices.compactMap { $0 < suggestions.count ? suggestions[$0] : nil },
            draftComments: resp.draftIndices.compactMap { $0 < draftComments.count ? draftComments[$0] : nil },
            threads: resp.threadIndices.compactMap { $0 < threads.count ? threads[$0] : nil }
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
        let req = WBFilterAndSortReq(
            items: items.enumerated().map { idx, item in
                WBFilterItemWire(
                    index: idx,
                    id: item.id,
                    title: item.title,
                    repository: item.repository,
                    authorLogin: item.authorLogin,
                    headRef: item.headRef,
                    number: item.number,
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
        let json = enPrCall(op: "workbench.filter_and_sort", inputJson: RustBridge.encode(req))
        guard let indices = RustBridge.decode(WBIndicesResp.self, from: json)?.indices else {
            return items
        }
        return indices.compactMap { $0 < items.count ? items[$0] : nil }
    }

    /// Parses `"owner/repo"` or a GitHub HTTPS/SSH repository URL into `(owner, repo)`.
    public static func parseRepoOwnerAndName(_ repository: String) -> (owner: String, repo: String)? {
        let json = enPrCall(
            op: "workbench.parse_repo_owner_and_name",
            inputJson: RustBridge.encode(WBValueReq(value: repository))
        )
        guard let resp = RustBridge.decode(WBOwnerRepoResp.self, from: json),
              let owner = resp.owner, let repo = resp.repo
        else { return nil }
        return (owner: owner, repo: repo)
    }

    /// Canonical native route path for one pull request (`/prs/:owner/:repo/:number`).
    public static func prRoutePath(owner: String, repo: String, number: Int) -> String {
        let req = WBPrRouteReq(owner: owner, repo: repo, number: number)
        let json = enPrCall(op: "workbench.pr_route_path", inputJson: RustBridge.encode(req))
        return RustBridge.decode(WBStringResp.self, from: json)?.value ?? "/prs/\(owner)/\(repo)/\(number)"
    }

    /// Converts a GitHub pull request web URL (`https://github.com/owner/repo/pull/123...`)
    /// into its native PR Review Workbench path (`/prs/owner/repo/123`).
    public static func workbenchPath(fromGitHubURL url: URL) -> String? {
        let json = enPrCall(
            op: "workbench.path_from_github_url",
            inputJson: RustBridge.encode(WBValueReq(value: url.absoluteString))
        )
        return RustBridge.decode(WBOptStringResp.self, from: json)?.value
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
        let req = WBResolveUrlReq(
            url: url.absoluteString,
            openPrsInWorkbench: openPRsInWorkbench,
            openLinksInBrowser: openLinksInBrowser,
            optionHeld: optionHeld
        )
        let json = enPrCall(op: "workbench.resolve_external_url", inputJson: RustBridge.encode(req))
        guard let resp = RustBridge.decode(WBResolveUrlResp.self, from: json) else {
            return .systemBrowser(url)
        }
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
        let req = WBInlineAnnotationsReq(
            path: path,
            draftComments: draftComments.enumerated().map { idx, c in
                WBAnnotationCommentWire(
                    index: idx,
                    id: c.id,
                    path: c.path,
                    line: c.line,
                    severity: c.severity,
                    status: c.status
                )
            },
            ghThreads: ghThreads.enumerated().map { idx, t in
                WBAnnotationThreadWire(index: idx, path: t.path, line: t.line, resolved: t.resolved)
            }
        )
        let json = enPrCall(op: "workbench.inline_annotations", inputJson: RustBridge.encode(req))
        guard let buckets = RustBridge.decode(WBInlineAnnotationsResp.self, from: json)?.buckets else {
            return [:]
        }
        var out: [Int: PRLineAnnotationBucket] = [:]
        for b in buckets {
            out[b.line] = PRLineAnnotationBucket(
                suggestions: b.suggestionIndices.compactMap { $0 < draftComments.count ? draftComments[$0] : nil },
                draftComments: b.draftIndices.compactMap { $0 < draftComments.count ? draftComments[$0] : nil },
                threads: b.threadIndices.compactMap { $0 < ghThreads.count ? ghThreads[$0] : nil }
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
        let req = WBInlineAnnotationsReq(
            path: path,
            draftComments: comments.enumerated().map { idx, c in
                WBAnnotationCommentWire(
                    index: idx,
                    id: c.id,
                    path: c.path,
                    line: c.line,
                    severity: c.severity,
                    status: c.status
                )
            },
            ghThreads: threads.enumerated().map { idx, t in
                WBAnnotationThreadWire(index: idx, path: t.path, line: t.line, resolved: t.resolved)
            }
        )
        let json = enPrCall(op: "workbench.file_annotation_counts", inputJson: RustBridge.encode(req))
        guard let resp = RustBridge.decode(WBFileAnnotationCountsResp.self, from: json) else {
            return (0, 0, 0)
        }
        return (resp.suggestions, resp.drafts, resp.unresolvedThreads)
    }

    /// Human-readable metadata, SF Symbol, and tone for a pre-review angle.
    public static func angleMeta(_ angle: String) -> PRAngleMeta {
        let json = enPrCall(op: "workbench.angle_meta", inputJson: RustBridge.encode(WBValueReq(value: angle)))
        if let resp = RustBridge.decode(WBAngleMetaResp.self, from: json) {
            return PRAngleMeta(
                id: resp.id,
                label: resp.label,
                shortLabel: resp.shortLabel,
                symbol: resp.symbol,
                tone: resp.tone
            )
        }
        return PRAngleMeta(id: angle.lowercased(), label: "General", shortLabel: "General", symbol: "sparkles", tone: "neutral")
    }

    /// Human-readable metadata, SF Symbol, tone, and sort rank for a finding severity.
    public static func severityMeta(_ severity: String) -> PRSeverityMeta {
        let json = enPrCall(op: "workbench.severity_meta", inputJson: RustBridge.encode(WBValueReq(value: severity)))
        if let resp = RustBridge.decode(WBSeverityMetaResp.self, from: json) {
            return PRSeverityMeta(
                id: resp.id,
                label: resp.label,
                symbol: resp.symbol,
                tone: resp.tone,
                rank: resp.rank
            )
        }
        return PRSeverityMeta(id: severity.lowercased(), label: "Note", symbol: "info.circle", tone: "neutral", rank: 4)
    }

    /// True if a GitHub check run conclusion represents a failure.
    public static func isCheckFailure(_ conclusion: String) -> Bool {
        let json = enPrCall(op: "workbench.is_check_failure", inputJson: RustBridge.encode(WBValueReq(value: conclusion)))
        return RustBridge.decode(WBBoolResp.self, from: json)?.value ?? false
    }

    /// Maps a PR CI state (`"passing"`, `"failing"`, `"pending"`, `"unknown"`) to a shell `Tone`.
    public static func ciTone(_ state: String) -> Tone {
        let json = enPrCall(op: "workbench.ci_tone", inputJson: RustBridge.encode(WBValueReq(value: state)))
        guard let raw = RustBridge.decode(WBStringResp.self, from: json)?.value else {
            return .neutral
        }
        return Tone(rawValue: raw) ?? .neutral
    }

    /// Human-readable label for a GitHub review submission event.
    public static func reviewEventLabel(_ event: String) -> String {
        let json = enPrCall(op: "workbench.review_event_label", inputJson: RustBridge.encode(WBValueReq(value: event)))
        return RustBridge.decode(WBStringResp.self, from: json)?.value ?? "Comment"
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
        let req = WBPrRouteReq(owner: owner, repo: repo, number: number)
        let json = enPrCall(op: "workbench.pr_nav_id", inputJson: RustBridge.encode(req))
        return RustBridge.decode(WBStringResp.self, from: json)?.value ?? "\(prItemPrefix)\(owner)/\(repo)#\(number)"
    }

    public static func fileNavId(_ path: String) -> String {
        let json = enPrCall(op: "workbench.file_nav_id", inputJson: RustBridge.encode(WBValueReq(value: path)))
        return RustBridge.decode(WBStringResp.self, from: json)?.value ?? "\(fileItemPrefix)\(path)"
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
            let json = enPrCall(
                op: "workbench.parse_nav_activate",
                inputJson: RustBridge.encode(WBValueReq(value: itemId))
            )
            guard let action = RustBridge.decode(WBNavActivateResp.self, from: json)?.action else {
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
                return .openPR(owner: owner, repo: repo, number: number, newTab: newTab)
            default:
                return nil
            }

        default:
            return nil
        }
    }
}
