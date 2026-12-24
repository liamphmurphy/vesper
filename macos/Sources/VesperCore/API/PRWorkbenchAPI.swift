import Foundation
import VesperClient

// MARK: - Model Identifiable Conformances

extension PRCommit: Identifiable {
    public var id: String { sha }
}

extension PRFile: Identifiable {
    public var id: String { filename }
}

extension PRCommitStatus: Identifiable {
    public var id: String { context }
}

extension PRReviewThreadItem: Identifiable {
    public var id: String {
        enApiPrThreadItemId(threadNodeId: threadNodeId, rootId: rootId, path: path, line: Int64(line), side: side)
    }
}

extension PRGuideFile: Identifiable {
    public var id: String { path }
}

// MARK: - Request Bodies

private struct PRSubmitReviewBody: Codable, Sendable, Equatable {
    var event: String
    var body: String
    var commitId: String

    enum CodingKeys: String, CodingKey {
        case event, body
        case commitId = "commit_id"
    }
}

// MARK: - API Request Builders

public enum PRWorkbenchAPI {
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
}
