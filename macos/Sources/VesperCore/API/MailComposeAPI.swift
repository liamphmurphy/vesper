import Foundation
import VesperClient

// MARK: - Mail Reader & Attachment Models

/// Metadata for a single MIME attachment in a parsed email message.
/// Raw bytes are never inlined in thread responses; download via `MailComposeAPI.attachmentDownloadURL`.
extension MailAttachmentPart: Identifiable {
    public var id: String { partId }
}

/// One decoded, sanitized email message inside a `MailThreadView`.
extension MailThreadMessage: Identifiable {
    public var id: String { "\(folder)#\(uid)" }
}

/// Chronologically ordered email thread returned by `GET /api/v1/mail/messages/{folder}/{uid}`.

// MARK: - Outbound SMTP & Gated Draft Models

/// Stored and effective outbound SMTP settings for the Mail Butler account.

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

/// Wrapper returned by `GET /api/v1/mail/drafts`.

/// Editable fields for creating or updating an outbound mail draft.

// MARK: - Request Bodies

private struct SaveMailAttachmentBody: Codable, Sendable, Equatable {
    var title: String
    var detail: String
}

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

    /// GET /api/v1/mail/messages/{folder}/{uid}
    public static func readThread(folder: String, uid: Int) -> APIRequest<MailThreadView> {
        APIRequest.get(
            "/mail/messages/\(APIPath.escape(folder))/\(uid)",
            template: "/mail/messages/{folder}/{uid}"
        )
    }

    /// POST /api/v1/mail/messages/{folder}/{uid}/attachments/{part}/save
    public static func saveAttachmentToLibrary(
        folder: String,
        uid: Int,
        partId: String,
        title: String = "",
        detail: String = ""
    ) -> APIRequest<API.LibraryItem> {
        APIRequest.post(
            "/mail/messages/\(APIPath.escape(folder))/\(uid)/attachments/\(APIPath.escape(partId))/save",
            template: "/mail/messages/{folder}/{uid}/attachments/{part}/save",
            body: .json(SaveMailAttachmentBody(title: title, detail: detail))
        )
    }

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

    /// POST /api/v1/mail/drafts
    public static func createDraft(_ input: MailDraftInput) -> APIRequest<MailDraft> {
        APIRequest.post("/mail/drafts", body: .json(input))
    }

    /// PATCH /api/v1/mail/drafts/{id}
    public static func updateDraft(id: String, _ input: MailDraftInput) -> APIRequest<MailDraft> {
        APIRequest.patch("/mail/drafts/\(APIPath.escape(id))", template: "/mail/drafts/{id}", body: .json(input))
    }

    /// DELETE /api/v1/mail/drafts/{id} (204 No Content)
    public static func deleteDraft(id: String) -> APIRequest<APIEmpty> {
        APIRequest.delete("/mail/drafts/\(APIPath.escape(id))", template: "/mail/drafts/{id}", decode: .empty)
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

    /// Direct download URL for an email attachment part.
    public static func attachmentDownloadURL(baseURL: URL, folder: String, uid: Int, partId: String) -> URL {
        let urlStr = peCompAttachmentDownloadUrl(
            baseUrl: baseURL.absoluteString,
            folder: folder,
            uid: Int64(uid),
            partId: partId
        )
        if let url = URL(string: urlStr) {
            return url
        }
        let encodedPath = "/api/v1/mail/messages/\(APIPath.escape(folder))/\(uid)/attachments/\(APIPath.escape(partId))"
        return baseURL.appendingPathComponent(encodedPath)
    }
}

// MARK: - Pure Logic Helpers

public enum MailComposeLogic: Sendable {
    /// Splits comma-, semicolon-, or newline-separated email addresses, trims whitespace,
    /// drops empty items, and deduplicates case-insensitively while preserving order.
    public static func parseAddressList(_ raw: String) -> [String] {
        peCompParseAddressList(raw: raw)
    }

    /// Formats an address array as a clean comma-separated list.
    public static func formatAddressList(_ addrs: [String]) -> String {
        peCompFormatAddressList(addrs: addrs)
    }

    /// Prefixes a subject with `"Re: "` without duplicating an existing `"Re:"` prefix.
    public static func replySubject(for original: String) -> String {
        peCompReplySubject(original: original)
    }

    /// Formats an attachment byte count into a human-readable size label (`"0 B"`, `"840 B"`, `"12.5 KB"`, `"3.4 MB"`, `"1.25 GB"`).
    public static func formatAttachmentSize(_ bytes: Int64) -> String {
        peCompFormatAttachmentSize(bytes: bytes)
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
