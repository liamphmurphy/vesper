import Foundation
import VesperClient

// MARK: - Provider Presets & Multi-Account Models

/// Default IMAP/SMTP/CardDAV connection preset for a mail provider.


/// API-safe summary of a configured mail account.
extension MailAccountSummary {
    public var effectiveDisplayName: String {
        peMailEffectiveDisplayName(displayName: displayName, fallbackEmail: email)
    }
    public var providerLabel: String {
        peMailProviderLabel(provider: provider)
    }
}


/// Summary of one local inbox/folder sync pass.

// MARK: - Synced Folders & Messages

/// One synced (or default fallback) mailbox folder.
extension MailFolderSummary: Identifiable {
    public var id: String {
        peMailFolderId(folderId: folderId, accountId: accountId, name: name)
    }
}


// MARK: - Waiting-For & Snooze Radar Models

/// A durable Waiting-For or Snooze Radar follow-up tracker.
extension MailFollowup {
    public var isWaitingFor: Bool { kind.lowercased() == "waiting_for" }
    public var isSnooze: Bool { kind.lowercased() == "snooze" }
    public var displayCounterparty: String {
        peMailEffectiveDisplayName(displayName: counterpartyName, fallbackEmail: counterpartyEmail)
    }
    public var kindLabel: String {
        peMailFollowupKindLabel(kind: kind)
    }
    public var statusLabel: String {
        peMailFollowupStatusLabel(status: status, kind: kind)
    }
    public var statusTone: String {
        peMailFollowupStatusTone(status: status, kind: kind)
    }
    public func isOverdue(now: Date = Date()) -> Bool {
        let nowSecs = now.timeIntervalSince1970
        let safeNow = nowSecs.isFinite ? nowSecs : 0
        return peMailFollowupIsOverdue(status: status, dueAt: dueAt, nowEpochSecs: safeNow)
    }
}


// MARK: - Synced Messages & State Patch

/// A locally cached message enriched with sender decision and active follow-up.
extension MailMessageItem {
    public var senderDisplayName: String {
        peMailSenderDisplayName(fromName: fromName, fromEmail: fromEmail)
    }
    public var hasOneClickUnsubscribe: Bool {
        peMailHasOneClickUnsubscribe(url: listUnsubscribeUrl, postHeader: listUnsubscribePost)
    }
}


// MARK: - Sender Screener, Newsletter Digest & Unsubscribe Models


extension MailNewsletterGroup: Identifiable {
    public var id: String { senderEmail }
    public var displayName: String {
        peMailEffectiveDisplayName(displayName: senderName, fallbackEmail: senderEmail)
    }
}


// MARK: - Private Request Bodies

private struct SetSenderDecisionBody: Codable, Sendable, Equatable {
    var decision: String
    var note: String
}

private struct UnsubscribeBody: Codable, Sendable, Equatable {
    var senderEmail: String
    var unsubscribeUrl: String
    var unsubscribePost: String
    var dryRun: Bool

    enum CodingKeys: String, CodingKey {
        case senderEmail = "sender_email"
        case unsubscribeUrl = "unsubscribe_url"
        case unsubscribePost = "unsubscribe_post"
        case dryRun = "dry_run"
    }
}

// MARK: - RFC 3339 Formatting Helper

public enum MailClientDate: Sendable {
    public static func iso8601String(from date: Date) -> String {
        let secs = date.timeIntervalSince1970
        let epochSecs: Int64 = secs.isFinite ? Int64(floor(secs)) : 0
        return peMailIso8601String(epochSecs: epochSecs)
    }
}

// MARK: - API Request Builders

public enum MailClientAPI {
    public static let mailInvalidation = QueryInvalidation(prefixes: [["mail"], ["home"]])

    /// GET /api/v1/mail/providers
    public static func providers() -> APIRequest<MailProvidersResponse> {
        APIRequest.get("/mail/providers")
    }

    /// GET /api/v1/mail/accounts
    public static func listAccounts() -> APIRequest<MailAccountsResponse> {
        APIRequest.get("/mail/accounts")
    }

    /// POST /api/v1/mail/accounts
    public static func createAccount(_ input: MailCreateAccountInput) -> APIRequest<MailAccountSummary> {
        APIRequest.post("/mail/accounts", body: .json(input))
    }

    /// PATCH /api/v1/mail/accounts/{id}
    public static func updateAccount(id: String, _ input: MailUpdateAccountInput) -> APIRequest<MailAccountSummary> {
        APIRequest.patch("/mail/accounts/\(APIPath.escape(id))", template: "/mail/accounts/{id}", body: .json(input))
    }

    /// DELETE /api/v1/mail/accounts/{id}
    public static func deleteAccount(id: String) -> APIRequest<APIEmpty> {
        APIRequest.delete("/mail/accounts/\(APIPath.escape(id))", template: "/mail/accounts/{id}", decode: .empty)
    }

    /// POST /api/v1/mail/accounts/{id}/primary
    public static func setPrimaryAccount(id: String) -> APIRequest<MailAccountSummary> {
        APIRequest.post("/mail/accounts/\(APIPath.escape(id))/primary", template: "/mail/accounts/{id}/primary")
    }

    /// POST /api/v1/mail/accounts/{id}/sync
    public static func syncAccount(id: String) -> APIRequest<MailSyncResult> {
        APIRequest.post("/mail/accounts/\(APIPath.escape(id))/sync", template: "/mail/accounts/{id}/sync")
    }

    /// GET /api/v1/mail/folders
    public static func listFolders(accountId: String? = nil) -> APIRequest<MailFoldersResponse> {
        APIRequest.get("/mail/folders", query: APIQuery.items(("account_id", accountId)))
    }

    /// GET /api/v1/mail/messages
    public static func listMessages(
        accountId: String? = nil,
        folder: String? = nil,
        query: String? = nil,
        unread: Bool? = nil,
        flagged: Bool? = nil,
        newsletters: Bool? = nil,
        includeArchived: Bool? = nil,
        screener: Bool? = nil,
        limit: Int? = nil,
        offset: Int? = nil
    ) -> APIRequest<MailMessagesResponse> {
        APIRequest.get(
            "/mail/messages",
            query: APIQuery.items(
                ("account_id", accountId),
                ("folder", folder),
                ("q", query),
                ("unread", unread),
                ("flagged", flagged),
                ("newsletters", newsletters),
                ("include_archived", includeArchived),
                ("screener", screener),
                ("limit", limit),
                ("offset", offset)
            )
        )
    }

    /// PATCH /api/v1/mail/messages/{id}
    public static func updateMessageState(id: String, _ patch: MailMessageStatePatch) -> APIRequest<MailMessageItem> {
        APIRequest.patch("/mail/messages/\(APIPath.escape(id))", template: "/mail/messages/{id}", body: .json(patch))
    }

    /// GET /api/v1/mail/followups
    public static func listFollowups(
        status: String? = nil,
        kind: String? = nil,
        limit: Int? = nil
    ) -> APIRequest<MailFollowupsResponse> {
        APIRequest.get(
            "/mail/followups",
            query: APIQuery.items(("status", status), ("kind", kind), ("limit", limit))
        )
    }

    /// GET /api/v1/mail/followups/due
    public static func listDueFollowups(limit: Int? = nil) -> APIRequest<MailFollowupsResponse> {
        APIRequest.get("/mail/followups/due", query: APIQuery.items(("limit", limit)))
    }

    /// POST /api/v1/mail/followups
    public static func createFollowup(_ input: MailCreateFollowupInput) -> APIRequest<MailFollowup> {
        APIRequest.post("/mail/followups", body: .json(input))
    }

    /// PATCH /api/v1/mail/followups/{id}
    public static func updateFollowup(id: String, _ input: MailUpdateFollowupInput) -> APIRequest<MailFollowup> {
        APIRequest.patch("/mail/followups/\(APIPath.escape(id))", template: "/mail/followups/{id}", body: .json(input))
    }

    /// GET /api/v1/mail/newsletters/digest
    public static func newsletterDigest(limit: Int? = nil) -> APIRequest<MailNewsletterDigest> {
        APIRequest.get("/mail/newsletters/digest", query: APIQuery.items(("limit", limit)))
    }

    /// GET /api/v1/mail/senders
    public static func listSenderDecisions() -> APIRequest<MailSenderDecisionsResponse> {
        APIRequest.get("/mail/senders")
    }

    /// PUT /api/v1/mail/senders/{email}
    public static func setSenderDecision(
        email: String,
        decision: String,
        note: String = ""
    ) -> APIRequest<MailSenderDecision> {
        APIRequest.put(
            "/mail/senders/\(APIPath.escape(email))",
            template: "/mail/senders/{email}",
            body: .json(SetSenderDecisionBody(decision: decision, note: note))
        )
    }

    /// POST /api/v1/mail/unsubscribe
    public static func unsubscribe(
        senderEmail: String,
        unsubscribeUrl: String,
        unsubscribePost: String = "",
        dryRun: Bool = false
    ) -> APIRequest<MailUnsubscribeResult> {
        APIRequest.post(
            "/mail/unsubscribe",
            body: .json(
                UnsubscribeBody(
                    senderEmail: senderEmail,
                    unsubscribeUrl: unsubscribeUrl,
                    unsubscribePost: unsubscribePost,
                    dryRun: dryRun
                )
            )
        )
    }
}
