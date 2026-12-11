import Foundation
import VesperClient

// MARK: - Outbound SMTP & Gated Draft Models

/// Lifecycle states for a human-gated outbound mail draft.
extension MailDraftStatus {
    public var label: String {
        MailComposeLogic.draftStatusLabel(rawValue)
    }
    public var tone: String {
        MailComposeLogic.draftStatusTone(rawValue)
    }
}

/// A human-gated outbound email draft or reply.
extension MailDraft {
    public var draftStatus: MailDraftStatus? {
        MailDraftStatus(rawValue: status.lowercased())
    }
}

// MARK: - Request Bodies

private struct UpdateMailSMTPBody: Codable, Sendable, Equatable {
    var smtpHost: String
    var smtpPort: Int

    enum CodingKeys: String, CodingKey {
        case smtpHost = "smtp_host"
        case smtpPort = "smtp_port"
    }
}

private struct ApproveMailDraftBody: Codable, Sendable, Equatable {
    var mode: String
}

private struct RejectMailDraftBody: Codable, Sendable, Equatable {
    var reason: String
}

// MARK: - API Request Builders

public enum MailComposeAPI {
    public static let draftsInvalidation = QueryInvalidation(prefixes: [["mail", "drafts"]])
    public static let smtpInvalidation = QueryInvalidation(prefixes: [["mail", "smtp"]])

    /// GET /api/v1/mail/smtp
    public static func getSMTPConfig() -> APIRequest<MailSMTPConfig> {
        APIRequest.get("/mail/smtp")
    }

    /// PUT /api/v1/mail/smtp
    public static func updateSMTPConfig(smtpHost: String, smtpPort: Int) -> APIRequest<MailSMTPConfig> {
        APIRequest.put("/mail/smtp", body: .json(UpdateMailSMTPBody(smtpHost: smtpHost, smtpPort: smtpPort)))
    }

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

// MARK: - Pure Logic Helpers

public enum MailComposeLogic: Sendable {
    /// Formats an address array as a clean comma-separated list.
    public static func formatAddressList(_ addrs: [String]) -> String {
        peCompFormatAddressList(addrs: addrs)
    }

    /// User-facing status label for a mail draft status string.
    public static func draftStatusLabel(_ status: String) -> String {
        peCompDraftStatusLabel(status: status)
    }

    /// `TonePill` tone token (`"human"`, `"review"`, `"done"`, `"blocked"`, `"neutral"`) for a mail draft status.
    public static func draftStatusTone(_ status: String) -> String {
        peCompDraftStatusTone(status: status)
    }
}
