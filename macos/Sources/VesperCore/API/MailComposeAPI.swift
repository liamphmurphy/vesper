import Foundation

// MARK: - Mail Reader & Attachment Models

/// Metadata for a single MIME attachment in a parsed email message.
/// Raw bytes are never inlined in thread responses; download via `MailComposeAPI.attachmentDownloadURL`.
public struct MailAttachmentPart: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String { partId }
    public var partId: String
    public var filename: String
    public var contentType: String
    public var size: Int64

    enum CodingKeys: String, CodingKey {
        case partId = "part_id"
        case filename
        case contentType = "content_type"
        case size
    }

    public init(
        partId: String = "",
        filename: String = "",
        contentType: String = "application/octet-stream",
        size: Int64 = 0
    ) {
        self.partId = partId
        self.filename = filename
        self.contentType = contentType
        self.size = size
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        partId = try c.decodeIfPresent(String.self, forKey: .partId) ?? ""
        filename = try c.decodeIfPresent(String.self, forKey: .filename) ?? ""
        contentType = try c.decodeIfPresent(String.self, forKey: .contentType) ?? "application/octet-stream"
        size = try c.decodeIfPresent(Int64.self, forKey: .size) ?? 0
    }
}

/// One decoded, sanitized email message inside a `MailThreadView`.
public struct MailThreadMessage: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String { "\(folder)#\(uid)" }
    public var uid: Int
    public var folder: String
    public var from: String
    public var to: [String]
    public var cc: [String]
    public var subject: String
    public var date: String
    public var messageId: String
    public var inReplyTo: String
    public var references: [String]
    public var textBody: String
    public var htmlBody: String
    public var attachments: [MailAttachmentPart]

    enum CodingKeys: String, CodingKey {
        case uid, folder, from, to, cc, subject, date, references, attachments
        case messageId = "message_id"
        case inReplyTo = "in_reply_to"
        case textBody = "text_body"
        case htmlBody = "html_body"
    }

    public init(
        uid: Int = 0,
        folder: String = "INBOX",
        from: String = "",
        to: [String] = [],
        cc: [String] = [],
        subject: String = "",
        date: String = "",
        messageId: String = "",
        inReplyTo: String = "",
        references: [String] = [],
        textBody: String = "",
        htmlBody: String = "",
        attachments: [MailAttachmentPart] = []
    ) {
        self.uid = uid
        self.folder = folder
        self.from = from
        self.to = to
        self.cc = cc
        self.subject = subject
        self.date = date
        self.messageId = messageId
        self.inReplyTo = inReplyTo
        self.references = references
        self.textBody = textBody
        self.htmlBody = htmlBody
        self.attachments = attachments
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        uid = try c.decodeIfPresent(Int.self, forKey: .uid) ?? 0
        folder = try c.decodeIfPresent(String.self, forKey: .folder) ?? "INBOX"
        from = try c.decodeIfPresent(String.self, forKey: .from) ?? ""
        to = try c.decodeIfPresent([String].self, forKey: .to) ?? []
        cc = try c.decodeIfPresent([String].self, forKey: .cc) ?? []
        subject = try c.decodeIfPresent(String.self, forKey: .subject) ?? ""
        date = try c.decodeIfPresent(String.self, forKey: .date) ?? ""
        messageId = try c.decodeIfPresent(String.self, forKey: .messageId) ?? ""
        inReplyTo = try c.decodeIfPresent(String.self, forKey: .inReplyTo) ?? ""
        references = try c.decodeIfPresent([String].self, forKey: .references) ?? []
        textBody = try c.decodeIfPresent(String.self, forKey: .textBody) ?? ""
        htmlBody = try c.decodeIfPresent(String.self, forKey: .htmlBody) ?? ""
        attachments = try c.decodeIfPresent([MailAttachmentPart].self, forKey: .attachments) ?? []
    }
}

/// Chronologically ordered email thread returned by `GET /api/v1/mail/messages/{folder}/{uid}`.
public struct MailThreadView: Codable, Sendable, Equatable, Hashable {
    public var folder: String
    public var targetUid: Int
    public var subject: String
    public var messages: [MailThreadMessage]

    enum CodingKeys: String, CodingKey {
        case folder, subject, messages
        case targetUid = "target_uid"
    }

    public init(
        folder: String = "INBOX",
        targetUid: Int = 0,
        subject: String = "",
        messages: [MailThreadMessage] = []
    ) {
        self.folder = folder
        self.targetUid = targetUid
        self.subject = subject
        self.messages = messages
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        folder = try c.decodeIfPresent(String.self, forKey: .folder) ?? "INBOX"
        targetUid = try c.decodeIfPresent(Int.self, forKey: .targetUid) ?? 0
        subject = try c.decodeIfPresent(String.self, forKey: .subject) ?? ""
        messages = try c.decodeIfPresent([MailThreadMessage].self, forKey: .messages) ?? []
    }
}

// MARK: - Outbound SMTP & Gated Draft Models

/// Stored and effective outbound SMTP settings for the Mail Butler account.
public struct MailSMTPConfig: Codable, Sendable, Equatable, Hashable {
    public var smtpHost: String
    public var smtpPort: Int
    public var effectiveHost: String
    public var effectivePort: Int

    enum CodingKeys: String, CodingKey {
        case smtpHost = "smtp_host"
        case smtpPort = "smtp_port"
        case effectiveHost = "effective_host"
        case effectivePort = "effective_port"
    }

    public init(
        smtpHost: String = "",
        smtpPort: Int = 587,
        effectiveHost: String = "",
        effectivePort: Int = 587
    ) {
        self.smtpHost = smtpHost
        self.smtpPort = smtpPort
        self.effectiveHost = effectiveHost
        self.effectivePort = effectivePort
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        smtpHost = try c.decodeIfPresent(String.self, forKey: .smtpHost) ?? ""
        smtpPort = try c.decodeIfPresent(Int.self, forKey: .smtpPort) ?? 587
        effectiveHost = try c.decodeIfPresent(String.self, forKey: .effectiveHost) ?? ""
        effectivePort = try c.decodeIfPresent(Int.self, forKey: .effectivePort) ?? 587
    }
}

/// Lifecycle states for a human-gated outbound mail draft.
public enum MailDraftStatus: String, CaseIterable, Codable, Sendable, Equatable, Hashable {
    case pendingApproval = "pending_approval"
    case savedToImap = "saved_to_imap"
    case sent = "sent"
    case rejected = "rejected"

    public var label: String {
        MailComposeLogic.draftStatusLabel(rawValue)
    }

    public var tone: String {
        MailComposeLogic.draftStatusTone(rawValue)
    }
}

/// A human-gated outbound email draft or reply.
public struct MailDraft: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var sessionId: String?
    public var personaId: String?
    public var to: [String]
    public var cc: [String]
    public var bcc: [String]
    public var subject: String
    public var bodyText: String
    public var inReplyTo: String
    public var referencesHdr: String
    public var threadFolder: String
    public var threadUid: Int
    public var status: String
    public var reason: String
    public var imapDraftUid: Int?
    public var sentAt: String?
    public var createdAt: String
    public var updatedAt: String

    public var draftStatus: MailDraftStatus? {
        MailDraftStatus(rawValue: status.lowercased())
    }

    enum CodingKeys: String, CodingKey {
        case id, to, cc, bcc, subject, status, reason
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case sessionId = "session_id"
        case personaId = "persona_id"
        case bodyText = "body_text"
        case inReplyTo = "in_reply_to"
        case referencesHdr = "references_hdr"
        case threadFolder = "thread_folder"
        case threadUid = "thread_uid"
        case imapDraftUid = "imap_draft_uid"
        case sentAt = "sent_at"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        workspaceId: String = "",
        userId: String = "",
        sessionId: String? = nil,
        personaId: String? = nil,
        to: [String] = [],
        cc: [String] = [],
        bcc: [String] = [],
        subject: String = "",
        bodyText: String = "",
        inReplyTo: String = "",
        referencesHdr: String = "",
        threadFolder: String = "",
        threadUid: Int = 0,
        status: String = MailDraftStatus.pendingApproval.rawValue,
        reason: String = "",
        imapDraftUid: Int? = nil,
        sentAt: String? = nil,
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.sessionId = sessionId
        self.personaId = personaId
        self.to = to
        self.cc = cc
        self.bcc = bcc
        self.subject = subject
        self.bodyText = bodyText
        self.inReplyTo = inReplyTo
        self.referencesHdr = referencesHdr
        self.threadFolder = threadFolder
        self.threadUid = threadUid
        self.status = status
        self.reason = reason
        self.imapDraftUid = imapDraftUid
        self.sentAt = sentAt
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        sessionId = try c.decodeIfPresent(String.self, forKey: .sessionId)
        personaId = try c.decodeIfPresent(String.self, forKey: .personaId)
        to = try c.decodeIfPresent([String].self, forKey: .to) ?? []
        cc = try c.decodeIfPresent([String].self, forKey: .cc) ?? []
        bcc = try c.decodeIfPresent([String].self, forKey: .bcc) ?? []
        subject = try c.decodeIfPresent(String.self, forKey: .subject) ?? ""
        bodyText = try c.decodeIfPresent(String.self, forKey: .bodyText) ?? ""
        inReplyTo = try c.decodeIfPresent(String.self, forKey: .inReplyTo) ?? ""
        referencesHdr = try c.decodeIfPresent(String.self, forKey: .referencesHdr) ?? ""
        threadFolder = try c.decodeIfPresent(String.self, forKey: .threadFolder) ?? ""
        threadUid = try c.decodeIfPresent(Int.self, forKey: .threadUid) ?? 0
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? MailDraftStatus.pendingApproval.rawValue
        reason = try c.decodeIfPresent(String.self, forKey: .reason) ?? ""
        imapDraftUid = try c.decodeIfPresent(Int.self, forKey: .imapDraftUid)
        sentAt = try c.decodeIfPresent(String.self, forKey: .sentAt)
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

/// Wrapper returned by `GET /api/v1/mail/drafts`.
public struct MailDraftsResponse: Codable, Sendable, Equatable, Hashable {
    public var drafts: [MailDraft]

    enum CodingKeys: String, CodingKey {
        case drafts
    }

    public init(drafts: [MailDraft] = []) {
        self.drafts = drafts
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        drafts = try c.decodeIfPresent([MailDraft].self, forKey: .drafts) ?? []
    }
}

/// Editable fields for creating or updating an outbound mail draft.
public struct MailDraftInput: Codable, Sendable, Equatable, Hashable {
    public var sessionId: String?
    public var personaId: String?
    public var to: [String]
    public var cc: [String]
    public var bcc: [String]
    public var subject: String
    public var bodyText: String
    public var inReplyTo: String
    public var referencesHdr: String
    public var threadFolder: String
    public var threadUid: Int
    public var reason: String

    enum CodingKeys: String, CodingKey {
        case to, cc, bcc, subject, reason
        case sessionId = "session_id"
        case personaId = "persona_id"
        case bodyText = "body_text"
        case inReplyTo = "in_reply_to"
        case referencesHdr = "references_hdr"
        case threadFolder = "thread_folder"
        case threadUid = "thread_uid"
    }

    public init(
        sessionId: String? = nil,
        personaId: String? = nil,
        to: [String] = [],
        cc: [String] = [],
        bcc: [String] = [],
        subject: String = "",
        bodyText: String = "",
        inReplyTo: String = "",
        referencesHdr: String = "",
        threadFolder: String = "",
        threadUid: Int = 0,
        reason: String = ""
    ) {
        self.sessionId = sessionId
        self.personaId = personaId
        self.to = to
        self.cc = cc
        self.bcc = bcc
        self.subject = subject
        self.bodyText = bodyText
        self.inReplyTo = inReplyTo
        self.referencesHdr = referencesHdr
        self.threadFolder = threadFolder
        self.threadUid = threadUid
        self.reason = reason
    }
}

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
        APIRequest(
            method: "GET",
            template: "/mail/messages/{folder}/{uid}",
            path: "/api/v1/mail/messages/\(APIPath.escape(folder))/\(uid)",
            decode: .json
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
        APIRequest(
            method: "POST",
            template: "/mail/messages/{folder}/{uid}/attachments/{part}/save",
            path: "/api/v1/mail/messages/\(APIPath.escape(folder))/\(uid)/attachments/\(APIPath.escape(partId))/save",
            body: .json(SaveMailAttachmentBody(title: title, detail: detail)),
            decode: .json
        )
    }

    /// GET /api/v1/mail/smtp
    public static func getSMTPConfig() -> APIRequest<MailSMTPConfig> {
        APIRequest(
            method: "GET",
            template: "/mail/smtp",
            path: "/api/v1/mail/smtp",
            decode: .json
        )
    }

    /// PUT /api/v1/mail/smtp
    public static func updateSMTPConfig(smtpHost: String, smtpPort: Int) -> APIRequest<MailSMTPConfig> {
        APIRequest(
            method: "PUT",
            template: "/mail/smtp",
            path: "/api/v1/mail/smtp",
            body: .json(UpdateMailSMTPBody(smtpHost: smtpHost, smtpPort: smtpPort)),
            decode: .json
        )
    }

    /// GET /api/v1/mail/drafts
    public static func listDrafts(status: String? = nil, limit: Int? = nil) -> APIRequest<MailDraftsResponse> {
        var params: [URLQueryItem] = []
        APIQuery.append(&params, "status", status)
        APIQuery.append(&params, "limit", limit)
        return APIRequest(
            method: "GET",
            template: "/mail/drafts",
            path: "/api/v1/mail/drafts",
            query: params,
            decode: .json
        )
    }

    /// POST /api/v1/mail/drafts
    public static func createDraft(_ input: MailDraftInput) -> APIRequest<MailDraft> {
        APIRequest(
            method: "POST",
            template: "/mail/drafts",
            path: "/api/v1/mail/drafts",
            body: .json(input),
            decode: .json
        )
    }

    /// PATCH /api/v1/mail/drafts/{id}
    public static func updateDraft(id: String, _ input: MailDraftInput) -> APIRequest<MailDraft> {
        APIRequest(
            method: "PATCH",
            template: "/mail/drafts/{id}",
            path: "/api/v1/mail/drafts/\(APIPath.escape(id))",
            body: .json(input),
            decode: .json
        )
    }

    /// DELETE /api/v1/mail/drafts/{id} (204 No Content)
    public static func deleteDraft(id: String) -> APIRequest<APIEmpty> {
        APIRequest(
            method: "DELETE",
            template: "/mail/drafts/{id}",
            path: "/api/v1/mail/drafts/\(APIPath.escape(id))",
            decode: .empty
        )
    }

    /// POST /api/v1/mail/drafts/{id}/approve (`mode`: `"imap_draft"` | `"send"`)
    public static func approveDraft(id: String, mode: String) -> APIRequest<MailDraft> {
        APIRequest(
            method: "POST",
            template: "/mail/drafts/{id}/approve",
            path: "/api/v1/mail/drafts/\(APIPath.escape(id))/approve",
            body: .json(ApproveMailDraftBody(mode: mode)),
            decode: .json
        )
    }

    /// POST /api/v1/mail/drafts/{id}/reject
    public static func rejectDraft(id: String, reason: String = "") -> APIRequest<MailDraft> {
        APIRequest(
            method: "POST",
            template: "/mail/drafts/{id}/reject",
            path: "/api/v1/mail/drafts/\(APIPath.escape(id))/reject",
            body: .json(RejectMailDraftBody(reason: reason)),
            decode: .json
        )
    }

    /// Direct download URL for an email attachment part.
    public static func attachmentDownloadURL(baseURL: URL, folder: String, uid: Int, partId: String) -> URL {
        let encodedPath = "/api/v1/mail/messages/\(APIPath.escape(folder))/\(uid)/attachments/\(APIPath.escape(partId))"
        if var comps = URLComponents(url: baseURL, resolvingAgainstBaseURL: false) {
            comps.percentEncodedPath = encodedPath
            comps.percentEncodedQuery = nil
            if let url = comps.url {
                return url
            }
        }
        return baseURL.appendingPathComponent(encodedPath)
    }
}

// MARK: - Pure Logic Helpers

public enum MailComposeLogic: Sendable {
    /// Splits comma-, semicolon-, or newline-separated email addresses, trims whitespace,
    /// drops empty items, and deduplicates case-insensitively while preserving order.
    public static func parseAddressList(_ raw: String) -> [String] {
        let separators = CharacterSet(charactersIn: ",;\r\n")
        var seen = Set<String>()
        var result: [String] = []
        for token in raw.components(separatedBy: separators) {
            let trimmed = token.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty else { continue }
            let key = trimmed.lowercased()
            if seen.insert(key).inserted {
                result.append(trimmed)
            }
        }
        return result
    }

    /// Formats an address array as a clean comma-separated list.
    public static func formatAddressList(_ addrs: [String]) -> String {
        addrs
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
            .joined(separator: ", ")
    }

    /// Prefixes a subject with `"Re: "` without duplicating an existing `"Re:"` prefix.
    public static func replySubject(for original: String) -> String {
        let trimmed = original.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return "Re: " }
        if trimmed.lowercased().hasPrefix("re:") {
            let remainder = trimmed.dropFirst(3).trimmingCharacters(in: .whitespacesAndNewlines)
            return remainder.isEmpty ? "Re: " : "Re: \(remainder)"
        }
        return "Re: \(trimmed)"
    }

    /// Formats an attachment byte count into a human-readable size label (`"0 B"`, `"840 B"`, `"12.5 KB"`, `"3.4 MB"`, `"1.25 GB"`).
    public static func formatAttachmentSize(_ bytes: Int64) -> String {
        guard bytes > 0 else { return "0 B" }
        let kb: Double = 1024
        let mb: Double = kb * 1024
        let gb: Double = mb * 1024
        let value = Double(bytes)
        let posix = Locale(identifier: "en_US_POSIX")
        if value < kb {
            return "\(bytes) B"
        }
        if value < mb {
            return String(format: "%.1f KB", locale: posix, value / kb)
        }
        if value < gb {
            return String(format: "%.1f MB", locale: posix, value / mb)
        }
        return String(format: "%.2f GB", locale: posix, value / gb)
    }

    /// User-facing status label for a mail draft status string.
    public static func draftStatusLabel(_ status: String) -> String {
        switch status.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case MailDraftStatus.pendingApproval.rawValue:
            return "Pending Approval"
        case MailDraftStatus.savedToImap.rawValue:
            return "Saved to IMAP"
        case MailDraftStatus.sent.rawValue:
            return "Sent"
        case MailDraftStatus.rejected.rawValue:
            return "Rejected"
        default:
            let cleaned = status.trimmingCharacters(in: .whitespacesAndNewlines)
            return cleaned.isEmpty ? "Unknown" : cleaned.replacingOccurrences(of: "_", with: " ").capitalized
        }
    }

    /// `TonePill` tone token (`"human"`, `"review"`, `"done"`, `"blocked"`, `"neutral"`) for a mail draft status.
    public static func draftStatusTone(_ status: String) -> String {
        switch status.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case MailDraftStatus.pendingApproval.rawValue:
            return "human"
        case MailDraftStatus.savedToImap.rawValue:
            return "review"
        case MailDraftStatus.sent.rawValue:
            return "done"
        case MailDraftStatus.rejected.rawValue:
            return "blocked"
        default:
            return "neutral"
        }
    }
}
