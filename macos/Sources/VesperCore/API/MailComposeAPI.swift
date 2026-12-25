import Foundation
import VesperClient

// MARK: - Outbound SMTP & Gated Draft Models

/// Lifecycle states for a human-gated outbound mail draft.
extension MailDraftStatus {
    public var label: String {
        peCompDraftStatusLabel(status: rawValue)
    }
    public var tone: String {
        peCompDraftStatusTone(status: rawValue)
    }
}

/// A human-gated outbound email draft or reply.
extension MailDraft {
    public var draftStatus: MailDraftStatus? {
        MailDraftStatus(rawValue: status.lowercased())
    }
}

// MARK: - Request Bodies

private struct ApproveMailDraftBody: Codable, Sendable, Equatable {
    var mode: String
}

private struct RejectMailDraftBody: Codable, Sendable, Equatable {
    var reason: String
}

// MARK: - API Request Builders

public enum MailComposeAPI {
    /// GET /api/v1/mail/drafts
    public static func listDrafts(status: String? = nil, limit: Int? = nil) -> APIRequest<MailDraftsResponse> {
        APIRequest.get("/mail/drafts", query: APIQuery.items(("status", status), ("limit", limit)))
    }

    /// POST /api/v1/mail/drafts/{id}/approve (`mode`: `"imap_draft"` | `"send"`)
    public static func approveDraft(id: String, mode: String) -> APIRequest<MailDraft> {
        APIRequest.post(
            "/mail/drafts/\(APIPath.escape(id))/approve",
            template: "/mail/drafts/{id}/approve",
            body: .json(ApproveMailDraftBody(mode: mode))
        )
    }

    /// POST /api/v1/mail/drafts/{id}/reject
    public static func rejectDraft(id: String, reason: String = "") -> APIRequest<MailDraft> {
        APIRequest.post(
            "/mail/drafts/\(APIPath.escape(id))/reject",
            template: "/mail/drafts/{id}/reject",
            body: .json(RejectMailDraftBody(reason: reason))
        )
    }
}
