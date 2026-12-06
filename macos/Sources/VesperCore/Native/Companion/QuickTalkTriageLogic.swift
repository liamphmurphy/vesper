import Foundation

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
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        let lower = trimmed.lowercased()

        // 1. Spoken "what's waiting on me?" / Needs You readout
        if lower.contains("waiting on me")
            || lower.contains("needs me")
            || lower.contains("needs you")
            || lower == "pending"
            || lower.hasPrefix("check pending")
            || lower.hasPrefix("any approvals")
            || lower.hasPrefix("what's pending")
            || lower.hasPrefix("whats pending") {
            return .listNeedsYou
        }

        // 2. Spoken approve / confirm
        if lower == "approve" || lower == "yes" || lower == "confirm"
            || lower.hasPrefix("approve ") || lower.hasPrefix("confirm ")
            || lower.hasPrefix("yes approve") || lower.hasPrefix("go ahead") {
            return .approve(code: extractCode(from: trimmed))
        }

        // 3. Spoken decline / reject / deny
        if lower == "reject" || lower == "decline" || lower == "deny" || lower == "no"
            || lower.hasPrefix("reject ") || lower.hasPrefix("decline ") || lower.hasPrefix("deny ") {
            return .decline(code: extractCode(from: trimmed))
        }

        // 4. Reminder phrasing
        let reminderPrefixes = [
            "remind me to ",
            "remind me ",
            "set a reminder to ",
            "set reminder to ",
            "create a reminder to ",
            "reminder: ",
            "reminder ",
        ]
        for prefix in reminderPrefixes where lower.hasPrefix(prefix) {
            let body = String(trimmed.dropFirst(prefix.count)).trimmingCharacters(in: .whitespacesAndNewlines)
            if !body.isEmpty {
                return .reminder(title: body)
            }
        }

        // 5. Explicit note/capture prefix or default fallback
        let capturePrefixes = ["capture ", "note ", "save note ", "take a note "]
        for prefix in capturePrefixes where lower.hasPrefix(prefix) {
            let body = String(trimmed.dropFirst(prefix.count)).trimmingCharacters(in: .whitespacesAndNewlines)
            if !body.isEmpty {
                return .captureNote(text: body)
            }
        }
        return .captureNote(text: trimmed)
    }

    /// Formats pending *Needs You* items into a concise spoken readout.
    public static func spokenSummary(for items: [API.InboxItem]) -> String {
        let pending = items.filter { $0.needsYou && !$0.resolved && !$0.read }
        guard !pending.isEmpty else {
            return "Nothing is waiting on you right now. Say a note or reminder to capture it."
        }
        let countLabel = pending.count == 1 ? "1 item" : "\(pending.count) items"
        let listed = pending.prefix(3).enumerated().map { idx, item in
            let title = item.title.trimmingCharacters(in: .whitespacesAndNewlines)
            return "\(ordinal(idx + 1)): \(title.isEmpty ? item.summary : title)."
        }.joined(separator: " ")
        return "You have \(countLabel) waiting on you. \(listed) Say approve, decline, or capture a note."
    }

    private static func extractCode(from text: String) -> String? {
        let crockfordCodeRegex = /\b([0-9A-HJKMNP-TV-Z]{3,4})\b/
        let words = text.uppercased().split(whereSeparator: { !$0.isLetter && !$0.isNumber }).map(String.init)
        let stopWords: Set<String> = ["YES", "NO", "AND", "THE", "FOR", "NOW", "ONE", "TOP", "ALL", "THIS", "THAT"]
        for word in words {
            guard !stopWords.contains(word) else { continue }
            if word.wholeMatch(of: crockfordCodeRegex) != nil, word.contains(where: \.isNumber) {
                return word
            }
        }
        return nil
    }

    private static func ordinal(_ n: Int) -> String {
        switch n {
        case 1: return "First"
        case 2: return "Second"
        case 3: return "Third"
        default: return "Item \(n)"
        }
    }
}
