import Foundation
import VesperClient

/// Pure speech-to-action routing for iOS Hands-Free "Quick Talk" Voice Triage.
/// Runs with zero LLM tokens so Action-Button / Lock-Screen captures, reminders,
/// and spoken *Needs You* approvals execute immediately.
public enum QuickTalkTriageLogic {
    public enum Command: Sendable, Equatable {
        case listNeedsYou
        case approve(code: String?)
        case decline(code: String?)
        case reminder(title: String)
        case captureNote(text: String)
    }

    /// Parses a spoken utterance into a deterministic triage or capture command.
    public static func parse(_ raw: String) -> Command? {
        guard let parsed = ccCompQuickTalkParse(raw: raw) else { return nil }
        switch parsed {
        case .listNeedsYou:
            return .listNeedsYou
        case .approve(let code):
            return .approve(code: code)
        case .decline(let code):
            return .decline(code: code)
        case .reminder(let title):
            return .reminder(title: title)
        case .captureNote(let text):
            return .captureNote(text: text)
        }
    }

    /// Formats pending *Needs You* items into a concise spoken readout.
    public static func spokenSummary(for items: [API.InboxItem]) -> String {
        ccCompQuickTalkSpokenSummary(
            items: items.map {
                CcCompQuickTalkInboxItem(
                    title: $0.title,
                    summary: $0.summary,
                    needsYou: $0.needsYou,
                    resolved: $0.resolved,
                    read: $0.read
                )
            }
        )
    }
}
