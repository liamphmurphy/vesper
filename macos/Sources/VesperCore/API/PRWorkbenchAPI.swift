import Foundation
import VesperClient

// MARK: - Pull Request Feed & Detail Models

/// One open pull request shown in the PR Review Workbench queue.

/// Response returned by `GET /api/v1/github/prs`.

/// One commit on a pull request.
extension PRCommit: Identifiable {
    public var id: String { sha }
}

/// One changed file in a pull request, including its unified diff patch.
extension PRFile: Identifiable {
    public var id: String { filename }
}

/// One GitHub check run on the PR head commit.

/// One legacy commit status on the PR head (Vercel, CircleCI, Buildkite, …).
extension PRCommitStatus: Identifiable {
    public var id: String { context }
}

/// The head commit's check runs and commit statuses rolled up into one state.

/// GitHub's answer to `POST .../merge`.

/// Sanitized log or check-run output returned by `GET .../checks/{check_id}/log`.

/// One submitted GitHub review on a PR.

/// One GitHub inline review comment.

/// One GitHub review conversation thread anchored to a file line.
extension PRReviewThreadItem: Identifiable {
    public var id: String {
        enApiPrThreadItemId(threadNodeId: threadNodeId, rootId: rootId, path: path, line: Int64(line), side: side)
    }
}

/// Full GitHub pull request detail including commits, changed files, check runs, reviews, and threads.

// MARK: - Local Review, Comments, Pre-Review & Envelope Models

/// One local draft or persona-proposed review record (`pr_reviews`).

/// One inline comment or AI pre-review suggestion (`pr_review_comments`).

/// One parallel AI pre-review execution record (`pr_prereview_runs`).

/// Active local workbench review state for one pull request.

/// Summary of a Vesper push request linked to this PR.

// MARK: - Guided Review

/// Something that backs, or is missing behind, a guide stop.

/// One hunk worth reading, with the reasons for its rank.

/// One changed file's category, risk and view state in the guide.
extension PRGuideFile: Identifiable {
    public var id: String { path }
}

/// Counts for the guide's progress line.

/// The reading order and review progress for one pull request: hunks ranked
/// riskiest first, files that need no reading set aside, and what the reviewer
/// has already viewed.

/// Response of `PUT /api/v1/github/prs/{owner}/{repo}/{number}/viewed`.

/// Response envelope returned by `GET /api/v1/github/prs/{owner}/{repo}/{number}`.

/// One line-pinned finding produced by an AI pre-review angle analyzer.

/// Response returned by `POST /api/v1/github/prs/{owner}/{repo}/{number}/prereview`.

/// GitHub's response to submitting a pull request review.

/// Response returned by `POST /api/v1/github/prs/reviews/{id}/submit`.

/// Response returned by `POST .../threads/resolve`.

/// Response returned by `POST /api/v1/github/prs/{owner}/{repo}/{number}/fix-loop`.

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
        enApiPrRoutePath(
            route: route,
            owner: owner,
            repo: repo,
            number: number.map(Int64.init),
            checkId: checkId,
            id: id
        ) ?? "/github/prs"
    }

    public static func detailInvalidation(owner: String, repo: String, number: Int) -> QueryInvalidation {
        QueryInvalidation(prefixes: enApiPrDetailInvalidationPrefixes(owner: owner, repo: repo, number: Int64(number)))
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

    /// 2c. `GET /api/v1/github/prs/{owner}/{repo}/{number}/file?path=...&ref=...`
    public static func getFileContent(
        owner: String,
        repo: String,
        number: Int,
        path: String,
        ref: String
    ) -> APIRequest<PRFileContent> {
        APIRequest.get(
            routePath("file_content", owner: owner, repo: repo, number: number),
            template: "/github/prs/{owner}/{repo}/{number}/file",
            query: APIQuery.items(("path", path), ("ref", ref))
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
