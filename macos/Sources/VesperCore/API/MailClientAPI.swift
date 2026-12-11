import Foundation
import VesperClient

// MARK: - Multi-Account & Follow-Up Models

/// API-safe summary of a configured mail account.
extension MailAccountSummary {
    public var effectiveDisplayName: String {
        peMailEffectiveDisplayName(displayName: displayName, fallbackEmail: email)
    }
    public var providerLabel: String {
        peMailProviderLabel(provider: provider)
    }
}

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

    /// GET /api/v1/mail/followups/due
    public static func listDueFollowups(limit: Int? = nil) -> APIRequest<MailFollowupsResponse> {
        APIRequest.get("/mail/followups/due", query: APIQuery.items(("limit", limit)))
    }

    /// PATCH /api/v1/mail/followups/{id}
    public static func updateFollowup(id: String, _ input: MailUpdateFollowupInput) -> APIRequest<MailFollowup> {
        APIRequest.patch("/mail/followups/\(APIPath.escape(id))", template: "/mail/followups/{id}", body: .json(input))
    }
}
