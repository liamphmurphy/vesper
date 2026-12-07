import Foundation
import VesperClient

/// Pure speech-to-action routing for iOS Hands-Free "Quick Talk" Voice Triage.
/// Runs with zero LLM tokens so Action-Button / Lock-Screen captures, reminders,
/// and spoken *Needs You* approvals execute immediately.
public enum QuickTalkTriageLogic {
    public typealias Command = CcCompQuickTalkCommand

    /// Parses a spoken utterance into a deterministic triage or capture command.
    public static func parse(_ raw: String) -> Command? {
        ccCompQuickTalkParse(raw: raw)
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
