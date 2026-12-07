import Foundation
import VesperClient

private struct PRAPIThreadIdReq: Encodable {
    let threadNodeId: String
    let rootId: Int64
    let path: String
    let line: Int
    let side: String
}

private struct PRAPIIdResp: Decodable {
    let id: String
}

private struct PRAPIRoutePathReq: Encodable {
    let route: String
    let owner: String?
    let repo: String?
    let number: Int?
    let checkId: Int64?
    let id: String?
}

private struct PRAPIPathResp: Decodable {
    let path: String
}

private struct PRAPIDetailInvalidationReq: Encodable {
    let owner: String
    let repo: String
    let number: Int
}

private struct PRAPIPrefixesResp: Decodable {
    let prefixes: [[String]]
}

// MARK: - Pull Request Feed & Detail Models

/// One open pull request shown in the PR Review Workbench queue.
public struct WorkbenchPRItem: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var owner: String
    public var repo: String
    public var repository: String
    public var number: Int
    public var title: String
    public var url: String
    public var state: String
    public var draft: Bool
    public var authorLogin: String
    public var authorAvatarUrl: String
    public var headRef: String
    public var baseRef: String
    public var headSha: String
    public var additions: Int
    public var deletions: Int
    public var changedFiles: Int
    public var commentCount: Int
    public var reviewThreadCount: Int
    public var unresolvedThreadCount: Int
    public var reviewDecision: String
    public var ciState: String
    public var authored: Bool
    public var reviewRequested: Bool
    public var direct: Bool
    public var team: Bool
    public var teams: [String]
    public var createdAt: String
    public var updatedAt: String
    public var linkedPushRequestId: String?
    public var localReviewStatus: String

    enum CodingKeys: String, CodingKey {
        case id, owner, repo, repository, number, title, url, state, draft
        case additions, deletions, authored, direct, team, teams
        case authorLogin = "author_login"
        case authorAvatarUrl = "author_avatar_url"
        case headRef = "head_ref"
        case baseRef = "base_ref"
        case headSha = "head_sha"
        case changedFiles = "changed_files"
        case commentCount = "comment_count"
        case reviewThreadCount = "review_thread_count"
        case unresolvedThreadCount = "unresolved_thread_count"
        case reviewDecision = "review_decision"
        case ciState = "ci_state"
        case reviewRequested = "review_requested"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
        case linkedPushRequestId = "linked_push_request_id"
        case localReviewStatus = "local_review_status"
    }

    public init(
        id: String = "",
        owner: String = "",
        repo: String = "",
        repository: String = "",
        number: Int = 0,
        title: String = "",
        url: String = "",
        state: String = "open",
        draft: Bool = false,
        authorLogin: String = "",
        authorAvatarUrl: String = "",
        headRef: String = "",
        baseRef: String = "",
        headSha: String = "",
        additions: Int = 0,
        deletions: Int = 0,
        changedFiles: Int = 0,
        commentCount: Int = 0,
        reviewThreadCount: Int = 0,
        unresolvedThreadCount: Int = 0,
        reviewDecision: String = "",
        ciState: String = "unknown",
        authored: Bool = false,
        reviewRequested: Bool = false,
        direct: Bool = false,
        team: Bool = false,
        teams: [String] = [],
        createdAt: String = "",
        updatedAt: String = "",
        linkedPushRequestId: String? = nil,
        localReviewStatus: String = ""
    ) {
        self.id = id
        self.owner = owner
        self.repo = repo
        self.repository = repository
        self.number = number
        self.title = title
        self.url = url
        self.state = state
        self.draft = draft
        self.authorLogin = authorLogin
        self.authorAvatarUrl = authorAvatarUrl
        self.headRef = headRef
        self.baseRef = baseRef
        self.headSha = headSha
        self.additions = additions
        self.deletions = deletions
        self.changedFiles = changedFiles
        self.commentCount = commentCount
        self.reviewThreadCount = reviewThreadCount
        self.unresolvedThreadCount = unresolvedThreadCount
        self.reviewDecision = reviewDecision
        self.ciState = ciState
        self.authored = authored
        self.reviewRequested = reviewRequested
        self.direct = direct
        self.team = team
        self.teams = teams
        self.createdAt = createdAt
        self.updatedAt = updatedAt
        self.linkedPushRequestId = linkedPushRequestId
        self.localReviewStatus = localReviewStatus
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
        owner = try c.decodeIfPresent(String.self, forKey: .owner) ?? ""
        repo = try c.decodeIfPresent(String.self, forKey: .repo) ?? ""
        repository = try c.decodeIfPresent(String.self, forKey: .repository) ?? ""
        number = try c.decodeIfPresent(Int.self, forKey: .number) ?? 0
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        url = try c.decodeIfPresent(String.self, forKey: .url) ?? ""
        state = try c.decodeIfPresent(String.self, forKey: .state) ?? "open"
        draft = try c.decodeIfPresent(Bool.self, forKey: .draft) ?? false
        authorLogin = try c.decodeIfPresent(String.self, forKey: .authorLogin) ?? ""
        authorAvatarUrl = try c.decodeIfPresent(String.self, forKey: .authorAvatarUrl) ?? ""
        headRef = try c.decodeIfPresent(String.self, forKey: .headRef) ?? ""
        baseRef = try c.decodeIfPresent(String.self, forKey: .baseRef) ?? ""
        headSha = try c.decodeIfPresent(String.self, forKey: .headSha) ?? ""
        additions = try c.decodeIfPresent(Int.self, forKey: .additions) ?? 0
        deletions = try c.decodeIfPresent(Int.self, forKey: .deletions) ?? 0
        changedFiles = try c.decodeIfPresent(Int.self, forKey: .changedFiles) ?? 0
        commentCount = try c.decodeIfPresent(Int.self, forKey: .commentCount) ?? 0
        reviewThreadCount = try c.decodeIfPresent(Int.self, forKey: .reviewThreadCount) ?? 0
        unresolvedThreadCount = try c.decodeIfPresent(Int.self, forKey: .unresolvedThreadCount) ?? 0
        reviewDecision = try c.decodeIfPresent(String.self, forKey: .reviewDecision) ?? ""
        ciState = try c.decodeIfPresent(String.self, forKey: .ciState) ?? "unknown"
        authored = try c.decodeIfPresent(Bool.self, forKey: .authored) ?? false
        reviewRequested = try c.decodeIfPresent(Bool.self, forKey: .reviewRequested) ?? false
        direct = try c.decodeIfPresent(Bool.self, forKey: .direct) ?? false
        team = try c.decodeIfPresent(Bool.self, forKey: .team) ?? false
        teams = try c.decodeIfPresent([String].self, forKey: .teams) ?? []
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
        linkedPushRequestId = try c.decodeIfPresent(String.self, forKey: .linkedPushRequestId)
        localReviewStatus = try c.decodeIfPresent(String.self, forKey: .localReviewStatus) ?? ""
    }
}

/// Response returned by `GET /api/v1/github/prs`.
public struct WorkbenchPRFeed: Codable, Sendable, Equatable, Hashable {
    public var configured: Bool
    public var viewerLogin: String
    public var scope: String
    public var syncedAt: String
    public var items: [WorkbenchPRItem]
    public var pendingReviews: [PRReviewRecord]

    enum CodingKeys: String, CodingKey {
        case configured, scope, items
        case viewerLogin = "viewer_login"
        case syncedAt = "synced_at"
        case pendingReviews = "pending_reviews"
    }

    public init(
        configured: Bool = true,
        viewerLogin: String = "",
        scope: String = "all",
        syncedAt: String = "",
        items: [WorkbenchPRItem] = [],
        pendingReviews: [PRReviewRecord] = []
    ) {
        self.configured = configured
        self.viewerLogin = viewerLogin
        self.scope = scope
        self.syncedAt = syncedAt
        self.items = items
        self.pendingReviews = pendingReviews
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        configured = try c.decodeIfPresent(Bool.self, forKey: .configured) ?? true
        viewerLogin = try c.decodeIfPresent(String.self, forKey: .viewerLogin) ?? ""
        scope = try c.decodeIfPresent(String.self, forKey: .scope) ?? "all"
        syncedAt = try c.decodeIfPresent(String.self, forKey: .syncedAt) ?? ""
        items = try c.decodeIfPresent([WorkbenchPRItem].self, forKey: .items) ?? []
        pendingReviews = try c.decodeIfPresent([PRReviewRecord].self, forKey: .pendingReviews) ?? []
    }
}

/// One commit on a pull request.
public struct PRCommit: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String { sha }
    public var sha: String
    public var message: String
    public var author: String
    public var date: String
    public var htmlUrl: String

    enum CodingKeys: String, CodingKey {
        case sha, message, author, date
        case htmlUrl = "html_url"
    }

    public init(
        sha: String = "",
        message: String = "",
        author: String = "",
        date: String = "",
        htmlUrl: String = ""
    ) {
        self.sha = sha
        self.message = message
        self.author = author
        self.date = date
        self.htmlUrl = htmlUrl
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        sha = try c.decodeIfPresent(String.self, forKey: .sha) ?? ""
        message = try c.decodeIfPresent(String.self, forKey: .message) ?? ""
        author = try c.decodeIfPresent(String.self, forKey: .author) ?? ""
        date = try c.decodeIfPresent(String.self, forKey: .date) ?? ""
        htmlUrl = try c.decodeIfPresent(String.self, forKey: .htmlUrl) ?? ""
    }
}

/// One changed file in a pull request, including its unified diff patch.
public struct PRFile: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String { filename }
    public var filename: String
    public var previousFilename: String
    public var status: String
    public var additions: Int
    public var deletions: Int
    public var changes: Int
    public var patch: String
    public var blobUrl: String

    enum CodingKeys: String, CodingKey {
        case filename, status, additions, deletions, changes, patch
        case previousFilename = "previous_filename"
        case blobUrl = "blob_url"
    }

    public init(
        filename: String = "",
        previousFilename: String = "",
        status: String = "modified",
        additions: Int = 0,
        deletions: Int = 0,
        changes: Int = 0,
        patch: String = "",
        blobUrl: String = ""
    ) {
        self.filename = filename
        self.previousFilename = previousFilename
        self.status = status
        self.additions = additions
        self.deletions = deletions
        self.changes = changes
        self.patch = patch
        self.blobUrl = blobUrl
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        filename = try c.decodeIfPresent(String.self, forKey: .filename) ?? ""
        previousFilename = try c.decodeIfPresent(String.self, forKey: .previousFilename) ?? ""
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? "modified"
        additions = try c.decodeIfPresent(Int.self, forKey: .additions) ?? 0
        deletions = try c.decodeIfPresent(Int.self, forKey: .deletions) ?? 0
        changes = try c.decodeIfPresent(Int.self, forKey: .changes) ?? 0
        patch = try c.decodeIfPresent(String.self, forKey: .patch) ?? ""
        blobUrl = try c.decodeIfPresent(String.self, forKey: .blobUrl) ?? ""
    }
}

/// One GitHub check run on the PR head commit.
public struct PRCheckRun: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: Int64
    public var name: String
    public var status: String
    public var conclusion: String
    public var detailsUrl: String
    public var htmlUrl: String
    public var startedAt: String?
    public var completedAt: String?
    public var title: String
    public var summary: String

    enum CodingKeys: String, CodingKey {
        case id, name, status, conclusion, title, summary
        case detailsUrl = "details_url"
        case htmlUrl = "html_url"
        case startedAt = "started_at"
        case completedAt = "completed_at"
    }

    public init(
        id: Int64 = 0,
        name: String = "",
        status: String = "",
        conclusion: String = "",
        detailsUrl: String = "",
        htmlUrl: String = "",
        startedAt: String? = nil,
        completedAt: String? = nil,
        title: String = "",
        summary: String = ""
    ) {
        self.id = id
        self.name = name
        self.status = status
        self.conclusion = conclusion
        self.detailsUrl = detailsUrl
        self.htmlUrl = htmlUrl
        self.startedAt = startedAt
        self.completedAt = completedAt
        self.title = title
        self.summary = summary
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(Int64.self, forKey: .id) ?? 0
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? ""
        conclusion = try c.decodeIfPresent(String.self, forKey: .conclusion) ?? ""
        detailsUrl = try c.decodeIfPresent(String.self, forKey: .detailsUrl) ?? ""
        htmlUrl = try c.decodeIfPresent(String.self, forKey: .htmlUrl) ?? ""
        startedAt = try c.decodeIfPresent(String.self, forKey: .startedAt)
        completedAt = try c.decodeIfPresent(String.self, forKey: .completedAt)
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        summary = try c.decodeIfPresent(String.self, forKey: .summary) ?? ""
    }
}

/// One legacy commit status on the PR head (Vercel, CircleCI, Buildkite, …).
public struct PRCommitStatus: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var context: String
    /// `pending`, `success`, `failure` or `error`.
    public var state: String
    public var description: String
    public var targetUrl: String
    public var updatedAt: String?

    public var id: String { context }

    enum CodingKeys: String, CodingKey {
        case context, state, description
        case targetUrl = "target_url"
        case updatedAt = "updated_at"
    }

    public init(context: String = "", state: String = "", description: String = "", targetUrl: String = "", updatedAt: String? = nil) {
        self.context = context
        self.state = state
        self.description = description
        self.targetUrl = targetUrl
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        context = try c.decodeIfPresent(String.self, forKey: .context) ?? ""
        state = try c.decodeIfPresent(String.self, forKey: .state) ?? ""
        description = try c.decodeIfPresent(String.self, forKey: .description) ?? ""
        targetUrl = try c.decodeIfPresent(String.self, forKey: .targetUrl) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt)
    }
}

/// The head commit's check runs and commit statuses rolled up into one state.
public struct PRCISummary: Codable, Sendable, Equatable, Hashable {
    /// `passing`, `failing`, `pending` or `none`.
    public var state: String
    public var total: Int
    public var passing: Int
    public var failing: Int
    public var pending: Int
    public var skipped: Int

    public init(state: String = "none", total: Int = 0, passing: Int = 0, failing: Int = 0, pending: Int = 0, skipped: Int = 0) {
        self.state = state
        self.total = total
        self.passing = passing
        self.failing = failing
        self.pending = pending
        self.skipped = skipped
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        state = try c.decodeIfPresent(String.self, forKey: .state) ?? "none"
        total = try c.decodeIfPresent(Int.self, forKey: .total) ?? 0
        passing = try c.decodeIfPresent(Int.self, forKey: .passing) ?? 0
        failing = try c.decodeIfPresent(Int.self, forKey: .failing) ?? 0
        pending = try c.decodeIfPresent(Int.self, forKey: .pending) ?? 0
        skipped = try c.decodeIfPresent(Int.self, forKey: .skipped) ?? 0
    }
}

/// GitHub's answer to `POST .../merge`.
public struct PRMergeResult: Codable, Sendable, Equatable, Hashable {
    public var merged: Bool
    public var sha: String
    public var message: String
    public var method: String

    public init(merged: Bool = false, sha: String = "", message: String = "", method: String = "") {
        self.merged = merged
        self.sha = sha
        self.message = message
        self.method = method
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        merged = try c.decodeIfPresent(Bool.self, forKey: .merged) ?? false
        sha = try c.decodeIfPresent(String.self, forKey: .sha) ?? ""
        message = try c.decodeIfPresent(String.self, forKey: .message) ?? ""
        method = try c.decodeIfPresent(String.self, forKey: .method) ?? ""
    }
}

/// Sanitized log or check-run output returned by `GET .../checks/{check_id}/log`.
public struct PRCheckRunLog: Codable, Sendable, Equatable, Hashable {
    public var checkRunId: Int64
    public var name: String
    public var status: String
    public var conclusion: String
    public var source: String
    public var log: String
    public var truncated: Bool

    enum CodingKeys: String, CodingKey {
        case name, status, conclusion, source, log, truncated
        case checkRunId = "check_run_id"
    }

    public init(
        checkRunId: Int64 = 0,
        name: String = "",
        status: String = "",
        conclusion: String = "",
        source: String = "check_run_output",
        log: String = "",
        truncated: Bool = false
    ) {
        self.checkRunId = checkRunId
        self.name = name
        self.status = status
        self.conclusion = conclusion
        self.source = source
        self.log = log
        self.truncated = truncated
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        checkRunId = try c.decodeIfPresent(Int64.self, forKey: .checkRunId) ?? 0
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? ""
        conclusion = try c.decodeIfPresent(String.self, forKey: .conclusion) ?? ""
        source = try c.decodeIfPresent(String.self, forKey: .source) ?? "check_run_output"
        log = try c.decodeIfPresent(String.self, forKey: .log) ?? ""
        truncated = try c.decodeIfPresent(Bool.self, forKey: .truncated) ?? false
    }
}

/// One submitted GitHub review on a PR.
public struct PRReviewSummary: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: Int64
    public var authorLogin: String
    public var state: String
    public var body: String
    public var submittedAt: String
    public var htmlUrl: String

    enum CodingKeys: String, CodingKey {
        case id, state, body
        case authorLogin = "author_login"
        case submittedAt = "submitted_at"
        case htmlUrl = "html_url"
    }

    public init(
        id: Int64 = 0,
        authorLogin: String = "",
        state: String = "",
        body: String = "",
        submittedAt: String = "",
        htmlUrl: String = ""
    ) {
        self.id = id
        self.authorLogin = authorLogin
        self.state = state
        self.body = body
        self.submittedAt = submittedAt
        self.htmlUrl = htmlUrl
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(Int64.self, forKey: .id) ?? 0
        authorLogin = try c.decodeIfPresent(String.self, forKey: .authorLogin) ?? ""
        state = try c.decodeIfPresent(String.self, forKey: .state) ?? ""
        body = try c.decodeIfPresent(String.self, forKey: .body) ?? ""
        submittedAt = try c.decodeIfPresent(String.self, forKey: .submittedAt) ?? ""
        htmlUrl = try c.decodeIfPresent(String.self, forKey: .htmlUrl) ?? ""
    }
}

/// One GitHub inline review comment.
public struct PRReviewCommentItem: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: Int64
    public var nodeId: String
    public var inReplyToId: Int64?
    public var path: String
    public var line: Int
    public var side: String
    public var diffHunk: String
    public var authorLogin: String
    public var body: String
    public var htmlUrl: String
    public var createdAt: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, path, line, side, body
        case nodeId = "node_id"
        case inReplyToId = "in_reply_to_id"
        case diffHunk = "diff_hunk"
        case authorLogin = "author_login"
        case htmlUrl = "html_url"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: Int64 = 0,
        nodeId: String = "",
        inReplyToId: Int64? = nil,
        path: String = "",
        line: Int = 0,
        side: String = "RIGHT",
        diffHunk: String = "",
        authorLogin: String = "",
        body: String = "",
        htmlUrl: String = "",
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.nodeId = nodeId
        self.inReplyToId = inReplyToId
        self.path = path
        self.line = line
        self.side = side
        self.diffHunk = diffHunk
        self.authorLogin = authorLogin
        self.body = body
        self.htmlUrl = htmlUrl
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(Int64.self, forKey: .id) ?? 0
        nodeId = try c.decodeIfPresent(String.self, forKey: .nodeId) ?? ""
        inReplyToId = try c.decodeIfPresent(Int64.self, forKey: .inReplyToId)
        path = try c.decodeIfPresent(String.self, forKey: .path) ?? ""
        line = try c.decodeIfPresent(Int.self, forKey: .line) ?? 0
        side = try c.decodeIfPresent(String.self, forKey: .side) ?? "RIGHT"
        diffHunk = try c.decodeIfPresent(String.self, forKey: .diffHunk) ?? ""
        authorLogin = try c.decodeIfPresent(String.self, forKey: .authorLogin) ?? ""
        body = try c.decodeIfPresent(String.self, forKey: .body) ?? ""
        htmlUrl = try c.decodeIfPresent(String.self, forKey: .htmlUrl) ?? ""
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

/// One GitHub review conversation thread anchored to a file line.
public struct PRReviewThreadItem: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String {
        let req = PRAPIThreadIdReq(threadNodeId: threadNodeId, rootId: rootId, path: path, line: line, side: side)
        let json = enPrCall(op: "api.thread_item_id", inputJson: RustBridge.encode(req))
        return RustBridge.decode(PRAPIIdResp.self, from: json)?.id ?? "\(path):\(line):\(side)"
    }

    public var threadNodeId: String
    public var rootId: Int64
    public var path: String
    public var line: Int
    public var side: String
    public var resolved: Bool
    public var outdated: Bool
    public var comments: [PRReviewCommentItem]

    enum CodingKeys: String, CodingKey {
        case path, line, side, resolved, outdated, comments
        case threadNodeId = "thread_node_id"
        case rootId = "root_id"
    }

    public init(
        threadNodeId: String = "",
        rootId: Int64 = 0,
        path: String = "",
        line: Int = 0,
        side: String = "RIGHT",
        resolved: Bool = false,
        outdated: Bool = false,
        comments: [PRReviewCommentItem] = []
    ) {
        self.threadNodeId = threadNodeId
        self.rootId = rootId
        self.path = path
        self.line = line
        self.side = side
        self.resolved = resolved
        self.outdated = outdated
        self.comments = comments
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        threadNodeId = try c.decodeIfPresent(String.self, forKey: .threadNodeId) ?? ""
        rootId = try c.decodeIfPresent(Int64.self, forKey: .rootId) ?? 0
        path = try c.decodeIfPresent(String.self, forKey: .path) ?? ""
        line = try c.decodeIfPresent(Int.self, forKey: .line) ?? 0
        side = try c.decodeIfPresent(String.self, forKey: .side) ?? "RIGHT"
        resolved = try c.decodeIfPresent(Bool.self, forKey: .resolved) ?? false
        outdated = try c.decodeIfPresent(Bool.self, forKey: .outdated) ?? false
        comments = try c.decodeIfPresent([PRReviewCommentItem].self, forKey: .comments) ?? []
    }
}

/// Full GitHub pull request detail including commits, changed files, check runs, reviews, and threads.
public struct PRDetail: Codable, Sendable, Equatable, Hashable {
    public var owner: String
    public var repo: String
    public var repository: String
    public var number: Int
    public var title: String
    public var body: String
    public var url: String
    public var state: String
    public var draft: Bool
    public var merged: Bool
    public var mergeable: Bool?
    public var mergeableState: String
    public var authorLogin: String
    public var authorAvatarUrl: String
    public var headRef: String
    public var headSha: String
    public var baseRef: String
    public var baseSha: String
    public var additions: Int
    public var deletions: Int
    public var changedFiles: Int
    public var createdAt: String
    public var updatedAt: String
    public var commits: [PRCommit]
    public var files: [PRFile]
    public var checkRuns: [PRCheckRun]
    /// Legacy commit statuses on the head commit, from CI that doesn't use check runs.
    public var statuses: [PRCommitStatus]
    /// The server's rollup of `checkRuns` and `statuses`.
    public var ci: PRCISummary
    /// Merge methods the repository allows, preferred first; empty when GitHub didn't say.
    public var mergeMethods: [String]
    /// Whether the GitHub token can merge here; nil when GitHub didn't say.
    public var viewerCanMerge: Bool?
    public var reviews: [PRReviewSummary]
    public var comments: [PRReviewCommentItem]
    public var threads: [PRReviewThreadItem]

    enum CodingKeys: String, CodingKey {
        case owner, repo, repository, number, title, body, url, state, draft, merged, mergeable
        case additions, deletions, commits, files, reviews, comments, threads, statuses, ci
        case mergeMethods = "merge_methods"
        case viewerCanMerge = "viewer_can_merge"
        case mergeableState = "mergeable_state"
        case authorLogin = "author_login"
        case authorAvatarUrl = "author_avatar_url"
        case headRef = "head_ref"
        case headSha = "head_sha"
        case baseRef = "base_ref"
        case baseSha = "base_sha"
        case changedFiles = "changed_files"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
        case checkRuns = "check_runs"
    }

    public init(
        owner: String = "",
        repo: String = "",
        repository: String = "",
        number: Int = 0,
        title: String = "",
        body: String = "",
        url: String = "",
        state: String = "open",
        draft: Bool = false,
        merged: Bool = false,
        mergeable: Bool? = nil,
        mergeableState: String = "",
        authorLogin: String = "",
        authorAvatarUrl: String = "",
        headRef: String = "",
        headSha: String = "",
        baseRef: String = "",
        baseSha: String = "",
        additions: Int = 0,
        deletions: Int = 0,
        changedFiles: Int = 0,
        createdAt: String = "",
        updatedAt: String = "",
        commits: [PRCommit] = [],
        files: [PRFile] = [],
        checkRuns: [PRCheckRun] = [],
        statuses: [PRCommitStatus] = [],
        ci: PRCISummary = PRCISummary(),
        mergeMethods: [String] = [],
        viewerCanMerge: Bool? = nil,
        reviews: [PRReviewSummary] = [],
        comments: [PRReviewCommentItem] = [],
        threads: [PRReviewThreadItem] = []
    ) {
        self.owner = owner
        self.repo = repo
        self.repository = repository
        self.number = number
        self.title = title
        self.body = body
        self.url = url
        self.state = state
        self.draft = draft
        self.merged = merged
        self.mergeable = mergeable
        self.mergeableState = mergeableState
        self.authorLogin = authorLogin
        self.authorAvatarUrl = authorAvatarUrl
        self.headRef = headRef
        self.headSha = headSha
        self.baseRef = baseRef
        self.baseSha = baseSha
        self.additions = additions
        self.deletions = deletions
        self.changedFiles = changedFiles
        self.createdAt = createdAt
        self.updatedAt = updatedAt
        self.commits = commits
        self.files = files
        self.checkRuns = checkRuns
        self.statuses = statuses
        self.ci = ci
        self.mergeMethods = mergeMethods
        self.viewerCanMerge = viewerCanMerge
        self.reviews = reviews
        self.comments = comments
        self.threads = threads
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        owner = try c.decodeIfPresent(String.self, forKey: .owner) ?? ""
        repo = try c.decodeIfPresent(String.self, forKey: .repo) ?? ""
        repository = try c.decodeIfPresent(String.self, forKey: .repository) ?? ""
        number = try c.decodeIfPresent(Int.self, forKey: .number) ?? 0
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        body = try c.decodeIfPresent(String.self, forKey: .body) ?? ""
        url = try c.decodeIfPresent(String.self, forKey: .url) ?? ""
        state = try c.decodeIfPresent(String.self, forKey: .state) ?? "open"
        draft = try c.decodeIfPresent(Bool.self, forKey: .draft) ?? false
        merged = try c.decodeIfPresent(Bool.self, forKey: .merged) ?? false
        mergeable = try c.decodeIfPresent(Bool.self, forKey: .mergeable)
        mergeableState = try c.decodeIfPresent(String.self, forKey: .mergeableState) ?? ""
        authorLogin = try c.decodeIfPresent(String.self, forKey: .authorLogin) ?? ""
        authorAvatarUrl = try c.decodeIfPresent(String.self, forKey: .authorAvatarUrl) ?? ""
        headRef = try c.decodeIfPresent(String.self, forKey: .headRef) ?? ""
        headSha = try c.decodeIfPresent(String.self, forKey: .headSha) ?? ""
        baseRef = try c.decodeIfPresent(String.self, forKey: .baseRef) ?? ""
        baseSha = try c.decodeIfPresent(String.self, forKey: .baseSha) ?? ""
        additions = try c.decodeIfPresent(Int.self, forKey: .additions) ?? 0
        deletions = try c.decodeIfPresent(Int.self, forKey: .deletions) ?? 0
        changedFiles = try c.decodeIfPresent(Int.self, forKey: .changedFiles) ?? 0
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
        commits = try c.decodeIfPresent([PRCommit].self, forKey: .commits) ?? []
        files = try c.decodeIfPresent([PRFile].self, forKey: .files) ?? []
        checkRuns = try c.decodeIfPresent([PRCheckRun].self, forKey: .checkRuns) ?? []
        statuses = try c.decodeIfPresent([PRCommitStatus].self, forKey: .statuses) ?? []
        ci = try c.decodeIfPresent(PRCISummary.self, forKey: .ci) ?? PRCISummary()
        mergeMethods = try c.decodeIfPresent([String].self, forKey: .mergeMethods) ?? []
        viewerCanMerge = try c.decodeIfPresent(Bool.self, forKey: .viewerCanMerge)
        reviews = try c.decodeIfPresent([PRReviewSummary].self, forKey: .reviews) ?? []
        comments = try c.decodeIfPresent([PRReviewCommentItem].self, forKey: .comments) ?? []
        threads = try c.decodeIfPresent([PRReviewThreadItem].self, forKey: .threads) ?? []
    }
}

// MARK: - Local Review, Comments, Pre-Review & Envelope Models

/// One local draft or persona-proposed review record (`pr_reviews`).
public struct PRReviewRecord: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var sessionId: String?
    public var personaId: String?
    public var repoOwner: String
    public var repoName: String
    public var prNumber: Int
    public var prUrl: String
    public var title: String
    public var headSha: String
    public var baseSha: String
    public var draftEvent: String
    public var draftBody: String
    public var status: String
    public var submittedAt: String?
    public var createdAt: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, title, status
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case sessionId = "session_id"
        case personaId = "persona_id"
        case repoOwner = "repo_owner"
        case repoName = "repo_name"
        case prNumber = "pr_number"
        case prUrl = "pr_url"
        case headSha = "head_sha"
        case baseSha = "base_sha"
        case draftEvent = "draft_event"
        case draftBody = "draft_body"
        case submittedAt = "submitted_at"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String = "",
        workspaceId: String = "",
        userId: String = "",
        sessionId: String? = nil,
        personaId: String? = nil,
        repoOwner: String = "",
        repoName: String = "",
        prNumber: Int = 0,
        prUrl: String = "",
        title: String = "",
        headSha: String = "",
        baseSha: String = "",
        draftEvent: String = "COMMENT",
        draftBody: String = "",
        status: String = "draft",
        submittedAt: String? = nil,
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.sessionId = sessionId
        self.personaId = personaId
        self.repoOwner = repoOwner
        self.repoName = repoName
        self.prNumber = prNumber
        self.prUrl = prUrl
        self.title = title
        self.headSha = headSha
        self.baseSha = baseSha
        self.draftEvent = draftEvent
        self.draftBody = draftBody
        self.status = status
        self.submittedAt = submittedAt
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        sessionId = try c.decodeIfPresent(String.self, forKey: .sessionId)
        personaId = try c.decodeIfPresent(String.self, forKey: .personaId)
        repoOwner = try c.decodeIfPresent(String.self, forKey: .repoOwner) ?? ""
        repoName = try c.decodeIfPresent(String.self, forKey: .repoName) ?? ""
        prNumber = try c.decodeIfPresent(Int.self, forKey: .prNumber) ?? 0
        prUrl = try c.decodeIfPresent(String.self, forKey: .prUrl) ?? ""
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        headSha = try c.decodeIfPresent(String.self, forKey: .headSha) ?? ""
        baseSha = try c.decodeIfPresent(String.self, forKey: .baseSha) ?? ""
        draftEvent = try c.decodeIfPresent(String.self, forKey: .draftEvent) ?? "COMMENT"
        draftBody = try c.decodeIfPresent(String.self, forKey: .draftBody) ?? ""
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? "draft"
        submittedAt = try c.decodeIfPresent(String.self, forKey: .submittedAt)
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

/// One inline comment or AI pre-review suggestion (`pr_review_comments`).
public struct PRReviewCommentRecord: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var reviewId: String
    public var workspaceId: String
    public var userId: String
    public var path: String
    public var line: Int
    public var side: String
    public var startLine: Int?
    public var body: String
    public var source: String
    public var angle: String
    public var severity: String
    public var status: String
    public var githubCommentId: Int64?
    public var createdAt: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, path, line, side, body, source, angle, severity, status
        case reviewId = "review_id"
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case startLine = "start_line"
        case githubCommentId = "github_comment_id"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String = "",
        reviewId: String = "",
        workspaceId: String = "",
        userId: String = "",
        path: String = "",
        line: Int = 1,
        side: String = "RIGHT",
        startLine: Int? = nil,
        body: String = "",
        source: String = "user",
        angle: String = "",
        severity: String = "",
        status: String = "draft",
        githubCommentId: Int64? = nil,
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.reviewId = reviewId
        self.workspaceId = workspaceId
        self.userId = userId
        self.path = path
        self.line = line
        self.side = side
        self.startLine = startLine
        self.body = body
        self.source = source
        self.angle = angle
        self.severity = severity
        self.status = status
        self.githubCommentId = githubCommentId
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
        reviewId = try c.decodeIfPresent(String.self, forKey: .reviewId) ?? ""
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        path = try c.decodeIfPresent(String.self, forKey: .path) ?? ""
        line = try c.decodeIfPresent(Int.self, forKey: .line) ?? 1
        side = try c.decodeIfPresent(String.self, forKey: .side) ?? "RIGHT"
        startLine = try c.decodeIfPresent(Int.self, forKey: .startLine)
        body = try c.decodeIfPresent(String.self, forKey: .body) ?? ""
        source = try c.decodeIfPresent(String.self, forKey: .source) ?? "user"
        angle = try c.decodeIfPresent(String.self, forKey: .angle) ?? ""
        severity = try c.decodeIfPresent(String.self, forKey: .severity) ?? ""
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? "draft"
        githubCommentId = try c.decodeIfPresent(Int64.self, forKey: .githubCommentId)
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

/// One parallel AI pre-review execution record (`pr_prereview_runs`).
public struct PRPreReviewRun: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var reviewId: String?
    public var repoOwner: String
    public var repoName: String
    public var prNumber: Int
    public var headSha: String
    public var status: String
    public var angles: [String]
    public var summaryMd: String
    public var findingsCount: Int
    public var createdAt: String
    public var finishedAt: String?

    enum CodingKeys: String, CodingKey {
        case id, status, angles
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case reviewId = "review_id"
        case repoOwner = "repo_owner"
        case repoName = "repo_name"
        case prNumber = "pr_number"
        case headSha = "head_sha"
        case summaryMd = "summary_md"
        case findingsCount = "findings_count"
        case createdAt = "created_at"
        case finishedAt = "finished_at"
    }

    public init(
        id: String = "",
        workspaceId: String = "",
        userId: String = "",
        reviewId: String? = nil,
        repoOwner: String = "",
        repoName: String = "",
        prNumber: Int = 0,
        headSha: String = "",
        status: String = "completed",
        angles: [String] = [],
        summaryMd: String = "",
        findingsCount: Int = 0,
        createdAt: String = "",
        finishedAt: String? = nil
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.reviewId = reviewId
        self.repoOwner = repoOwner
        self.repoName = repoName
        self.prNumber = prNumber
        self.headSha = headSha
        self.status = status
        self.angles = angles
        self.summaryMd = summaryMd
        self.findingsCount = findingsCount
        self.createdAt = createdAt
        self.finishedAt = finishedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        reviewId = try c.decodeIfPresent(String.self, forKey: .reviewId)
        repoOwner = try c.decodeIfPresent(String.self, forKey: .repoOwner) ?? ""
        repoName = try c.decodeIfPresent(String.self, forKey: .repoName) ?? ""
        prNumber = try c.decodeIfPresent(Int.self, forKey: .prNumber) ?? 0
        headSha = try c.decodeIfPresent(String.self, forKey: .headSha) ?? ""
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? "completed"
        angles = try c.decodeIfPresent([String].self, forKey: .angles) ?? []
        summaryMd = try c.decodeIfPresent(String.self, forKey: .summaryMd) ?? ""
        findingsCount = try c.decodeIfPresent(Int.self, forKey: .findingsCount) ?? 0
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        finishedAt = try c.decodeIfPresent(String.self, forKey: .finishedAt)
    }
}

/// Active local workbench review state for one pull request.
public struct PRActiveReviewState: Codable, Sendable, Equatable, Hashable {
    public var draft: PRReviewRecord?
    public var pendingReviews: [PRReviewRecord]
    public var comments: [PRReviewCommentRecord]
    public var latestPrereview: PRPreReviewRun?

    enum CodingKeys: String, CodingKey {
        case draft, comments
        case pendingReviews = "pending_reviews"
        case latestPrereview = "latest_prereview"
    }

    public init(
        draft: PRReviewRecord? = nil,
        pendingReviews: [PRReviewRecord] = [],
        comments: [PRReviewCommentRecord] = [],
        latestPrereview: PRPreReviewRun? = nil
    ) {
        self.draft = draft
        self.pendingReviews = pendingReviews
        self.comments = comments
        self.latestPrereview = latestPrereview
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        draft = try c.decodeIfPresent(PRReviewRecord.self, forKey: .draft)
        pendingReviews = try c.decodeIfPresent([PRReviewRecord].self, forKey: .pendingReviews) ?? []
        comments = try c.decodeIfPresent([PRReviewCommentRecord].self, forKey: .comments) ?? []
        latestPrereview = try c.decodeIfPresent(PRPreReviewRun.self, forKey: .latestPrereview)
    }
}

/// Summary of a Vesper push request linked to this PR.
public struct PRLinkedPushRequest: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var chatId: String
    public var branch: String
    public var repoUrl: String
    public var state: String
    public var prUrl: String

    enum CodingKeys: String, CodingKey {
        case id, branch, state
        case chatId = "chat_id"
        case repoUrl = "repo_url"
        case prUrl = "pr_url"
    }

    public init(
        id: String = "",
        chatId: String = "",
        branch: String = "",
        repoUrl: String = "",
        state: String = "",
        prUrl: String = ""
    ) {
        self.id = id
        self.chatId = chatId
        self.branch = branch
        self.repoUrl = repoUrl
        self.state = state
        self.prUrl = prUrl
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
        chatId = try c.decodeIfPresent(String.self, forKey: .chatId) ?? ""
        branch = try c.decodeIfPresent(String.self, forKey: .branch) ?? ""
        repoUrl = try c.decodeIfPresent(String.self, forKey: .repoUrl) ?? ""
        state = try c.decodeIfPresent(String.self, forKey: .state) ?? ""
        prUrl = try c.decodeIfPresent(String.self, forKey: .prUrl) ?? ""
    }
}

// MARK: - Guided Review

/// Something that backs, or is missing behind, a guide stop.
public struct PRGuideEvidence: Codable, Sendable, Equatable, Hashable {
    /// `"test"`, `"no_test"`, `"finding"` or `"thread"`.
    public var kind: String
    public var label: String
    /// The file to open for a `"test"`.
    public var path: String

    enum CodingKeys: String, CodingKey {
        case kind, label, path
    }

    public init(kind: String = "", label: String = "", path: String = "") {
        self.kind = kind
        self.label = label
        self.path = path
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? ""
        label = try c.decodeIfPresent(String.self, forKey: .label) ?? ""
        path = try c.decodeIfPresent(String.self, forKey: .path) ?? ""
    }
}

/// One hunk worth reading, with the reasons for its rank.
public struct PRGuideStop: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var path: String
    public var hunk: Int
    public var line: Int
    public var endLine: Int
    public var additions: Int
    public var deletions: Int
    public var risk: Int
    /// `"high"`, `"medium"` or `"low"`.
    public var level: String
    public var reasons: [String]
    public var evidence: [PRGuideEvidence]

    enum CodingKeys: String, CodingKey {
        case id, path, hunk, line, additions, deletions, risk, level, reasons, evidence
        case endLine = "end_line"
    }

    public init(
        id: String = "",
        path: String = "",
        hunk: Int = 0,
        line: Int = 0,
        endLine: Int = 0,
        additions: Int = 0,
        deletions: Int = 0,
        risk: Int = 0,
        level: String = "low",
        reasons: [String] = [],
        evidence: [PRGuideEvidence] = []
    ) {
        self.id = id
        self.path = path
        self.hunk = hunk
        self.line = line
        self.endLine = endLine
        self.additions = additions
        self.deletions = deletions
        self.risk = risk
        self.level = level
        self.reasons = reasons
        self.evidence = evidence
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
        path = try c.decodeIfPresent(String.self, forKey: .path) ?? ""
        hunk = try c.decodeIfPresent(Int.self, forKey: .hunk) ?? 0
        line = try c.decodeIfPresent(Int.self, forKey: .line) ?? 0
        endLine = try c.decodeIfPresent(Int.self, forKey: .endLine) ?? 0
        additions = try c.decodeIfPresent(Int.self, forKey: .additions) ?? 0
        deletions = try c.decodeIfPresent(Int.self, forKey: .deletions) ?? 0
        risk = try c.decodeIfPresent(Int.self, forKey: .risk) ?? 0
        level = try c.decodeIfPresent(String.self, forKey: .level) ?? "low"
        reasons = try c.decodeIfPresent([String].self, forKey: .reasons) ?? []
        evidence = try c.decodeIfPresent([PRGuideEvidence].self, forKey: .evidence) ?? []
    }
}

/// One changed file's category, risk and view state in the guide.
public struct PRGuideFile: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String { path }
    public var path: String
    /// `"code"`, `"test"`, `"docs"`, `"config"` or `"mechanical"`.
    public var category: String
    /// Why a mechanical file needs no reading (`"Lockfile"`, `"Generated code"`…).
    public var mechanicalReason: String
    public var risk: Int
    public var level: String
    public var stops: Int
    /// Identifies the file's diff; marking the file viewed records it.
    public var patchHash: String
    /// `"unviewed"`, `"viewed"`, or `"changed"` (viewed, and the diff has changed since).
    public var view: String
    public var viewedAt: String

    enum CodingKeys: String, CodingKey {
        case path, category, risk, level, stops, view
        case mechanicalReason = "mechanical_reason"
        case patchHash = "patch_hash"
        case viewedAt = "viewed_at"
    }

    public init(
        path: String = "",
        category: String = "code",
        mechanicalReason: String = "",
        risk: Int = 0,
        level: String = "low",
        stops: Int = 0,
        patchHash: String = "",
        view: String = "unviewed",
        viewedAt: String = ""
    ) {
        self.path = path
        self.category = category
        self.mechanicalReason = mechanicalReason
        self.risk = risk
        self.level = level
        self.stops = stops
        self.patchHash = patchHash
        self.view = view
        self.viewedAt = viewedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        path = try c.decodeIfPresent(String.self, forKey: .path) ?? ""
        category = try c.decodeIfPresent(String.self, forKey: .category) ?? "code"
        mechanicalReason = try c.decodeIfPresent(String.self, forKey: .mechanicalReason) ?? ""
        risk = try c.decodeIfPresent(Int.self, forKey: .risk) ?? 0
        level = try c.decodeIfPresent(String.self, forKey: .level) ?? "low"
        stops = try c.decodeIfPresent(Int.self, forKey: .stops) ?? 0
        patchHash = try c.decodeIfPresent(String.self, forKey: .patchHash) ?? ""
        view = try c.decodeIfPresent(String.self, forKey: .view) ?? "unviewed"
        viewedAt = try c.decodeIfPresent(String.self, forKey: .viewedAt) ?? ""
    }
}

/// Counts for the guide's progress line.
public struct PRGuideSummary: Codable, Sendable, Equatable, Hashable {
    public var files: Int
    public var viewed: Int
    public var changedSinceViewed: Int
    public var mechanical: Int
    public var stops: Int
    public var highRiskStops: Int
    public var failingChecks: [String]
    public var passingChecks: Int
    public var pendingChecks: Int

    enum CodingKeys: String, CodingKey {
        case files, viewed, mechanical, stops
        case changedSinceViewed = "changed_since_viewed"
        case highRiskStops = "high_risk_stops"
        case failingChecks = "failing_checks"
        case passingChecks = "passing_checks"
        case pendingChecks = "pending_checks"
    }

    public init(
        files: Int = 0,
        viewed: Int = 0,
        changedSinceViewed: Int = 0,
        mechanical: Int = 0,
        stops: Int = 0,
        highRiskStops: Int = 0,
        failingChecks: [String] = [],
        passingChecks: Int = 0,
        pendingChecks: Int = 0
    ) {
        self.files = files
        self.viewed = viewed
        self.changedSinceViewed = changedSinceViewed
        self.mechanical = mechanical
        self.stops = stops
        self.highRiskStops = highRiskStops
        self.failingChecks = failingChecks
        self.passingChecks = passingChecks
        self.pendingChecks = pendingChecks
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        files = try c.decodeIfPresent(Int.self, forKey: .files) ?? 0
        viewed = try c.decodeIfPresent(Int.self, forKey: .viewed) ?? 0
        changedSinceViewed = try c.decodeIfPresent(Int.self, forKey: .changedSinceViewed) ?? 0
        mechanical = try c.decodeIfPresent(Int.self, forKey: .mechanical) ?? 0
        stops = try c.decodeIfPresent(Int.self, forKey: .stops) ?? 0
        highRiskStops = try c.decodeIfPresent(Int.self, forKey: .highRiskStops) ?? 0
        failingChecks = try c.decodeIfPresent([String].self, forKey: .failingChecks) ?? []
        passingChecks = try c.decodeIfPresent(Int.self, forKey: .passingChecks) ?? 0
        pendingChecks = try c.decodeIfPresent(Int.self, forKey: .pendingChecks) ?? 0
    }
}

/// The reading order and review progress for one pull request: hunks ranked
/// riskiest first, files that need no reading set aside, and what the reviewer
/// has already viewed.
public struct PRReviewGuide: Codable, Sendable, Equatable, Hashable {
    public var headSha: String
    public var stops: [PRGuideStop]
    public var files: [PRGuideFile]
    public var summary: PRGuideSummary

    enum CodingKeys: String, CodingKey {
        case stops, files, summary
        case headSha = "head_sha"
    }

    public init(
        headSha: String = "",
        stops: [PRGuideStop] = [],
        files: [PRGuideFile] = [],
        summary: PRGuideSummary = PRGuideSummary()
    ) {
        self.headSha = headSha
        self.stops = stops
        self.files = files
        self.summary = summary
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        headSha = try c.decodeIfPresent(String.self, forKey: .headSha) ?? ""
        stops = try c.decodeIfPresent([PRGuideStop].self, forKey: .stops) ?? []
        files = try c.decodeIfPresent([PRGuideFile].self, forKey: .files) ?? []
        summary = try c.decodeIfPresent(PRGuideSummary.self, forKey: .summary) ?? PRGuideSummary()
    }
}

/// Response of `PUT /api/v1/github/prs/{owner}/{repo}/{number}/viewed`.
public struct PRFileViewedResponse: Codable, Sendable, Equatable, Hashable {
    public var path: String
    public var view: String

    enum CodingKeys: String, CodingKey {
        case path, view
    }

    public init(path: String = "", view: String = "unviewed") {
        self.path = path
        self.view = view
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        path = try c.decodeIfPresent(String.self, forKey: .path) ?? ""
        view = try c.decodeIfPresent(String.self, forKey: .view) ?? "unviewed"
    }
}

/// Response envelope returned by `GET /api/v1/github/prs/{owner}/{repo}/{number}`.
public struct PRDetailEnvelope: Codable, Sendable, Equatable, Hashable {
    public var pr: PRDetail
    public var activeReview: PRActiveReviewState
    public var linkedPushRequest: PRLinkedPushRequest?
    /// Nil from a server that predates guided review.
    public var guide: PRReviewGuide?

    enum CodingKeys: String, CodingKey {
        case pr, guide
        case activeReview = "active_review"
        case linkedPushRequest = "linked_push_request"
    }

    public init(
        pr: PRDetail = PRDetail(),
        activeReview: PRActiveReviewState = PRActiveReviewState(),
        linkedPushRequest: PRLinkedPushRequest? = nil,
        guide: PRReviewGuide? = nil
    ) {
        self.pr = pr
        self.activeReview = activeReview
        self.linkedPushRequest = linkedPushRequest
        self.guide = guide
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        pr = try c.decodeIfPresent(PRDetail.self, forKey: .pr) ?? PRDetail()
        activeReview = try c.decodeIfPresent(PRActiveReviewState.self, forKey: .activeReview) ?? PRActiveReviewState()
        linkedPushRequest = try c.decodeIfPresent(PRLinkedPushRequest.self, forKey: .linkedPushRequest)
        guide = try c.decodeIfPresent(PRReviewGuide.self, forKey: .guide)
    }
}

/// One line-pinned finding produced by an AI pre-review angle analyzer.
public struct PRPreReviewFinding: Codable, Sendable, Equatable, Hashable {
    public var path: String
    public var line: Int
    public var side: String
    public var angle: String
    public var severity: String
    public var title: String
    public var body: String

    public init(
        path: String = "",
        line: Int = 1,
        side: String = "RIGHT",
        angle: String = "",
        severity: String = "",
        title: String = "",
        body: String = ""
    ) {
        self.path = path
        self.line = line
        self.side = side
        self.angle = angle
        self.severity = severity
        self.title = title
        self.body = body
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        path = try c.decodeIfPresent(String.self, forKey: .path) ?? ""
        line = try c.decodeIfPresent(Int.self, forKey: .line) ?? 1
        side = try c.decodeIfPresent(String.self, forKey: .side) ?? "RIGHT"
        angle = try c.decodeIfPresent(String.self, forKey: .angle) ?? ""
        severity = try c.decodeIfPresent(String.self, forKey: .severity) ?? ""
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        body = try c.decodeIfPresent(String.self, forKey: .body) ?? ""
    }
}

/// Response returned by `POST /api/v1/github/prs/{owner}/{repo}/{number}/prereview`.
public struct PRPreReviewResponse: Codable, Sendable, Equatable, Hashable {
    public var run: PRPreReviewRun
    public var review: PRReviewRecord
    public var findings: [PRPreReviewFinding]
    public var comments: [PRReviewCommentRecord]

    public init(
        run: PRPreReviewRun = PRPreReviewRun(),
        review: PRReviewRecord = PRReviewRecord(),
        findings: [PRPreReviewFinding] = [],
        comments: [PRReviewCommentRecord] = []
    ) {
        self.run = run
        self.review = review
        self.findings = findings
        self.comments = comments
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        run = try c.decodeIfPresent(PRPreReviewRun.self, forKey: .run) ?? PRPreReviewRun()
        review = try c.decodeIfPresent(PRReviewRecord.self, forKey: .review) ?? PRReviewRecord()
        findings = try c.decodeIfPresent([PRPreReviewFinding].self, forKey: .findings) ?? []
        comments = try c.decodeIfPresent([PRReviewCommentRecord].self, forKey: .comments) ?? []
    }
}

/// GitHub's response to submitting a pull request review.
public struct PRSubmittedGitHubReview: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: Int64
    public var state: String
    public var body: String
    public var htmlUrl: String
    public var commitId: String
    public var submittedAt: String

    enum CodingKeys: String, CodingKey {
        case id, state, body
        case htmlUrl = "html_url"
        case commitId = "commit_id"
        case submittedAt = "submitted_at"
    }

    public init(
        id: Int64 = 0,
        state: String = "",
        body: String = "",
        htmlUrl: String = "",
        commitId: String = "",
        submittedAt: String = ""
    ) {
        self.id = id
        self.state = state
        self.body = body
        self.htmlUrl = htmlUrl
        self.commitId = commitId
        self.submittedAt = submittedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(Int64.self, forKey: .id) ?? 0
        state = try c.decodeIfPresent(String.self, forKey: .state) ?? ""
        body = try c.decodeIfPresent(String.self, forKey: .body) ?? ""
        htmlUrl = try c.decodeIfPresent(String.self, forKey: .htmlUrl) ?? ""
        commitId = try c.decodeIfPresent(String.self, forKey: .commitId) ?? ""
        submittedAt = try c.decodeIfPresent(String.self, forKey: .submittedAt) ?? ""
    }
}

/// Response returned by `POST /api/v1/github/prs/reviews/{id}/submit`.
public struct PRSubmitReviewResponse: Codable, Sendable, Equatable, Hashable {
    public var review: PRReviewRecord
    public var githubReview: PRSubmittedGitHubReview
    public var submittedComments: Int

    enum CodingKeys: String, CodingKey {
        case review
        case githubReview = "github_review"
        case submittedComments = "submitted_comments"
    }

    public init(
        review: PRReviewRecord = PRReviewRecord(),
        githubReview: PRSubmittedGitHubReview = PRSubmittedGitHubReview(),
        submittedComments: Int = 0
    ) {
        self.review = review
        self.githubReview = githubReview
        self.submittedComments = submittedComments
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        review = try c.decodeIfPresent(PRReviewRecord.self, forKey: .review) ?? PRReviewRecord()
        githubReview = try c.decodeIfPresent(PRSubmittedGitHubReview.self, forKey: .githubReview) ?? PRSubmittedGitHubReview()
        submittedComments = try c.decodeIfPresent(Int.self, forKey: .submittedComments) ?? 0
    }
}

/// Response returned by `POST .../threads/resolve`.
public struct PRResolveThreadResponse: Codable, Sendable, Equatable, Hashable {
    public var threadNodeId: String
    public var resolved: Bool

    enum CodingKeys: String, CodingKey {
        case threadNodeId = "thread_node_id"
        case resolved
    }

    public init(threadNodeId: String = "", resolved: Bool = false) {
        self.threadNodeId = threadNodeId
        self.resolved = resolved
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        threadNodeId = try c.decodeIfPresent(String.self, forKey: .threadNodeId) ?? ""
        resolved = try c.decodeIfPresent(Bool.self, forKey: .resolved) ?? false
    }
}

/// Response returned by `POST /api/v1/github/prs/{owner}/{repo}/{number}/fix-loop`.
public struct PRFixLoopResponse: Codable, Sendable, Equatable, Hashable {
    public var chatId: String
    public var messageId: String?
    public var linkedPushRequestId: String?
    public var repository: String
    public var prNumber: Int
    public var branch: String
    public var failingChecks: Int
    public var unresolvedThreads: Int

    enum CodingKeys: String, CodingKey {
        case repository, branch
        case chatId = "chat_id"
        case messageId = "message_id"
        case linkedPushRequestId = "linked_push_request_id"
        case prNumber = "pr_number"
        case failingChecks = "failing_checks"
        case unresolvedThreads = "unresolved_threads"
    }

    public init(
        chatId: String = "",
        messageId: String? = nil,
        linkedPushRequestId: String? = nil,
        repository: String = "",
        prNumber: Int = 0,
        branch: String = "",
        failingChecks: Int = 0,
        unresolvedThreads: Int = 0
    ) {
        self.chatId = chatId
        self.messageId = messageId
        self.linkedPushRequestId = linkedPushRequestId
        self.repository = repository
        self.prNumber = prNumber
        self.branch = branch
        self.failingChecks = failingChecks
        self.unresolvedThreads = unresolvedThreads
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        chatId = try c.decodeIfPresent(String.self, forKey: .chatId) ?? ""
        messageId = try c.decodeIfPresent(String.self, forKey: .messageId)
        linkedPushRequestId = try c.decodeIfPresent(String.self, forKey: .linkedPushRequestId)
        repository = try c.decodeIfPresent(String.self, forKey: .repository) ?? ""
        prNumber = try c.decodeIfPresent(Int.self, forKey: .prNumber) ?? 0
        branch = try c.decodeIfPresent(String.self, forKey: .branch) ?? ""
        failingChecks = try c.decodeIfPresent(Int.self, forKey: .failingChecks) ?? 0
        unresolvedThreads = try c.decodeIfPresent(Int.self, forKey: .unresolvedThreads) ?? 0
    }
}

// MARK: - Request Bodies

private struct PRPreReviewBody: Codable, Sendable, Equatable {
    var angles: [String]?
}

private struct PRDraftReviewBody: Codable, Sendable, Equatable {
    var event: String
    var body: String
    var headSha: String
    var baseSha: String
    var title: String
    var prUrl: String

    enum CodingKeys: String, CodingKey {
        case event, body, title
        case headSha = "head_sha"
        case baseSha = "base_sha"
        case prUrl = "pr_url"
    }
}

private struct PRAddCommentBody: Codable, Sendable, Equatable {
    var reviewId: String?
    var path: String
    var line: Int
    var side: String
    var startLine: Int?
    var body: String
    var headSha: String

    enum CodingKeys: String, CodingKey {
        case path, line, side, body
        case reviewId = "review_id"
        case startLine = "start_line"
        case headSha = "head_sha"
    }
}

private struct PRUpdateCommentBody: Codable, Sendable, Equatable {
    var body: String?
    var line: Int?
    var side: String?
    var startLine: Int?

    enum CodingKeys: String, CodingKey {
        case body, line, side
        case startLine = "start_line"
    }
}

private struct PRPromoteSuggestionBody: Codable, Sendable, Equatable {
    var body: String
}

private struct PRSubmitReviewBody: Codable, Sendable, Equatable {
    var event: String
    var body: String
    var commitId: String

    enum CodingKeys: String, CodingKey {
        case event, body
        case commitId = "commit_id"
    }
}

private struct PRReplyThreadBody: Codable, Sendable, Equatable {
    var inReplyToId: Int64
    var body: String

    enum CodingKeys: String, CodingKey {
        case inReplyToId = "in_reply_to_id"
        case body
    }
}

private struct PRResolveThreadBody: Codable, Sendable, Equatable {
    var threadNodeId: String
    var resolved: Bool

    enum CodingKeys: String, CodingKey {
        case threadNodeId = "thread_node_id"
        case resolved
    }
}

private struct PRMergeBody: Codable, Sendable, Equatable {
    var method: String
    var expectedHeadSha: String

    enum CodingKeys: String, CodingKey {
        case method
        case expectedHeadSha = "expected_head_sha"
    }
}

private struct PRFileViewedBody: Codable, Sendable, Equatable {
    var path: String
    var patchHash: String
    var viewed: Bool

    enum CodingKeys: String, CodingKey {
        case path, viewed
        case patchHash = "patch_hash"
    }
}

private struct PRFixLoopBody: Codable, Sendable, Equatable {
    var mode: String
    var extraInstructions: String

    enum CodingKeys: String, CodingKey {
        case mode
        case extraInstructions = "extra_instructions"
    }
}

// MARK: - API Request Builders

public enum PRWorkbenchAPI {
    public static let listInvalidation = QueryInvalidation(prefixes: [["github", "prs"]])

    private static func routePath(
        _ route: String,
        owner: String? = nil,
        repo: String? = nil,
        number: Int? = nil,
        checkId: Int64? = nil,
        id: String? = nil
    ) -> String {
        let req = PRAPIRoutePathReq(route: route, owner: owner, repo: repo, number: number, checkId: checkId, id: id)
        let json = enPrCall(op: "api.route_path", inputJson: RustBridge.encode(req))
        return RustBridge.decode(PRAPIPathResp.self, from: json)?.path ?? "/github/prs"
    }

    public static func detailInvalidation(owner: String, repo: String, number: Int) -> QueryInvalidation {
        let req = PRAPIDetailInvalidationReq(owner: owner, repo: repo, number: number)
        let json = enPrCall(op: "api.detail_invalidation_prefixes", inputJson: RustBridge.encode(req))
        let prefixes = RustBridge.decode(PRAPIPrefixesResp.self, from: json)?.prefixes ?? [
            ["github", "prs", owner, repo, String(number)],
            ["github", "prs"],
        ]
        return QueryInvalidation(prefixes: prefixes)
    }

    /// 1. `GET /api/v1/github/prs`
    public static func listPRs(scope: String = "all", refresh: Bool = false) -> APIRequest<WorkbenchPRFeed> {
        APIRequest.get(routePath("list_prs"), query: APIQuery.items(("scope", scope), ("refresh", refresh ? "1" : nil)))
    }

    /// 2. `GET /api/v1/github/prs/{owner}/{repo}/{number}`
    public static func getPRDetail(owner: String, repo: String, number: Int) -> APIRequest<PRDetailEnvelope> {
        APIRequest.get(
            routePath("pr_detail", owner: owner, repo: repo, number: number),
            template: "/github/prs/{owner}/{repo}/{number}"
        )
    }

    /// 2b. `PUT /api/v1/github/prs/{owner}/{repo}/{number}/viewed`
    public static func setFileViewed(
        owner: String,
        repo: String,
        number: Int,
        path: String,
        patchHash: String,
        viewed: Bool
    ) -> APIRequest<PRFileViewedResponse> {
        APIRequest.put(
            routePath("set_file_viewed", owner: owner, repo: repo, number: number),
            template: "/github/prs/{owner}/{repo}/{number}/viewed",
            body: .json(PRFileViewedBody(path: path, patchHash: patchHash, viewed: viewed))
        )
    }

    /// 3. `GET /api/v1/github/prs/{owner}/{repo}/{number}/checks/{check_id}/log`
    public static func getCheckLog(owner: String, repo: String, number: Int, checkId: Int64) -> APIRequest<PRCheckRunLog> {
        APIRequest.get(
            routePath("check_log", owner: owner, repo: repo, number: number, checkId: checkId),
            template: "/github/prs/{owner}/{repo}/{number}/checks/{check_id}/log"
        )
    }

    /// 4. `POST /api/v1/github/prs/{owner}/{repo}/{number}/prereview`
    public static func runPreReview(owner: String, repo: String, number: Int, angles: [String]? = nil) -> APIRequest<PRPreReviewResponse> {
        APIRequest.post(
            routePath("prereview", owner: owner, repo: repo, number: number),
            template: "/github/prs/{owner}/{repo}/{number}/prereview",
            body: .json(PRPreReviewBody(angles: angles))
        )
    }

    /// 5. `PUT /api/v1/github/prs/{owner}/{repo}/{number}/review`
    public static func updateDraftReview(
        owner: String,
        repo: String,
        number: Int,
        event: String,
        body: String,
        headSha: String = "",
        baseSha: String = "",
        title: String = "",
        prUrl: String = ""
    ) -> APIRequest<PRReviewRecord> {
        APIRequest.put(
            routePath("draft_review", owner: owner, repo: repo, number: number),
            template: "/github/prs/{owner}/{repo}/{number}/review",
            body: .json(PRDraftReviewBody(
                event: event,
                body: body,
                headSha: headSha,
                baseSha: baseSha,
                title: title,
                prUrl: prUrl
            ))
        )
    }

    /// 6. `POST /api/v1/github/prs/{owner}/{repo}/{number}/comments`
    public static func addComment(
        owner: String,
        repo: String,
        number: Int,
        path: String,
        line: Int,
        side: String = "RIGHT",
        startLine: Int? = nil,
        body: String,
        reviewId: String? = nil,
        headSha: String = ""
    ) -> APIRequest<PRReviewCommentRecord> {
        APIRequest.post(
            routePath("add_comment", owner: owner, repo: repo, number: number),
            template: "/github/prs/{owner}/{repo}/{number}/comments",
            body: .json(PRAddCommentBody(
                reviewId: reviewId,
                path: path,
                line: line,
                side: side,
                startLine: startLine,
                body: body,
                headSha: headSha
            ))
        )
    }

    /// 7a. `PATCH /api/v1/github/prs/comments/{id}`
    public static func updateComment(
        commentId: String,
        body: String? = nil,
        line: Int? = nil,
        side: String? = nil,
        startLine: Int? = nil
    ) -> APIRequest<PRReviewCommentRecord> {
        APIRequest.patch(
            routePath("comment", id: commentId),
            template: "/github/prs/comments/{id}",
            body: .json(PRUpdateCommentBody(body: body, line: line, side: side, startLine: startLine))
        )
    }

    /// 7b. `DELETE /api/v1/github/prs/comments/{id}` (204 No Content)
    public static func deleteComment(commentId: String) -> APIRequest<APIEmpty> {
        APIRequest.delete(routePath("comment", id: commentId), template: "/github/prs/comments/{id}", decode: .empty)
    }

    /// 8a. `POST /api/v1/github/prs/comments/{id}/promote`
    public static func promoteSuggestion(commentId: String, body: String = "") -> APIRequest<PRReviewCommentRecord> {
        APIRequest.post(
            routePath("promote_comment", id: commentId),
            template: "/github/prs/comments/{id}/promote",
            body: .json(PRPromoteSuggestionBody(body: body))
        )
    }

    /// 8b. `POST /api/v1/github/prs/comments/{id}/dismiss`
    public static func dismissSuggestion(commentId: String) -> APIRequest<PRReviewCommentRecord> {
        APIRequest.post(routePath("dismiss_comment", id: commentId), template: "/github/prs/comments/{id}/dismiss")
    }

    /// 9. `POST /api/v1/github/prs/reviews/{id}/submit`
    public static func submitReview(
        reviewId: String,
        event: String = "",
        body: String = "",
        commitId: String = ""
    ) -> APIRequest<PRSubmitReviewResponse> {
        APIRequest.post(
            routePath("submit_review", id: reviewId),
            template: "/github/prs/reviews/{id}/submit",
            body: .json(PRSubmitReviewBody(event: event, body: body, commitId: commitId))
        )
    }

    /// 10. `POST /api/v1/github/prs/reviews/{id}/reject`
    public static func rejectReview(reviewId: String) -> APIRequest<PRReviewRecord> {
        APIRequest.post(routePath("reject_review", id: reviewId), template: "/github/prs/reviews/{id}/reject")
    }

    /// 11a. `POST /api/v1/github/prs/{owner}/{repo}/{number}/threads/reply`
    public static func replyToThread(
        owner: String,
        repo: String,
        number: Int,
        inReplyToId: Int64,
        body: String
    ) -> APIRequest<PRReviewCommentItem> {
        APIRequest.post(
            routePath("reply_thread", owner: owner, repo: repo, number: number),
            template: "/github/prs/{owner}/{repo}/{number}/threads/reply",
            body: .json(PRReplyThreadBody(inReplyToId: inReplyToId, body: body))
        )
    }

    /// 11b. `POST /api/v1/github/prs/{owner}/{repo}/{number}/threads/resolve`
    public static func resolveThread(
        owner: String,
        repo: String,
        number: Int,
        threadNodeId: String,
        resolved: Bool
    ) -> APIRequest<PRResolveThreadResponse> {
        APIRequest.post(
            routePath("resolve_thread", owner: owner, repo: repo, number: number),
            template: "/github/prs/{owner}/{repo}/{number}/threads/resolve",
            body: .json(PRResolveThreadBody(threadNodeId: threadNodeId, resolved: resolved))
        )
    }

    /// 12. `POST /api/v1/github/prs/{owner}/{repo}/{number}/fix-loop`
    /// Merges the PR at `expectedHeadSha`, the head the person reviewed: GitHub refuses
    /// it if the branch has moved since.
    public static func mergePR(
        owner: String,
        repo: String,
        number: Int,
        method: String,
        expectedHeadSha: String
    ) -> APIRequest<PRMergeResult> {
        APIRequest.post(
            routePath("merge_pr", owner: owner, repo: repo, number: number),
            template: "/github/prs/{owner}/{repo}/{number}/merge",
            body: .json(PRMergeBody(method: method, expectedHeadSha: expectedHeadSha))
        )
    }

    public static func launchFixLoop(
        owner: String,
        repo: String,
        number: Int,
        mode: String = "all",
        extraInstructions: String = ""
    ) -> APIRequest<PRFixLoopResponse> {
        APIRequest.post(
            routePath("fix_loop", owner: owner, repo: repo, number: number),
            template: "/github/prs/{owner}/{repo}/{number}/fix-loop",
            body: .json(PRFixLoopBody(mode: mode, extraInstructions: extraInstructions))
        )
    }
}
