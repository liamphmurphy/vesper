import Foundation
import VesperClient

// MARK: - Multi-Account & Follow-Up Models

/// API-safe summary of a configured mail account.

/// A durable Waiting-For or Snooze Radar follow-up tracker.
extension MailFollowup {
    public var isWaitingFor: Bool { kind.lowercased() == "waiting_for" }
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
}

// MARK: - API Request Builders

public enum MailClientAPI {
    /// GET /api/v1/mail/providers
    public static func providers() -> APIRequest<MailProvidersResponse> {
        APIRequest.get("/mail/providers")
    }
}
