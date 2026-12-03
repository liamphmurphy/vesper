import Foundation

/// User preferences controlling the Option C composer-docked follow-up suggestion rail.
public enum ChatSuggestedPromptsPreference {
    public enum ClickAction: String, CaseIterable, Sendable, Equatable {
        /// Plain click sends the suggested prompt immediately; hover pencil / Option-click prefills.
        case send
        /// Plain click prefills the composer for review; hover send button / Option-click sends immediately.
        case prefill
    }

    public static let enabledKey = "VesperShowSuggestedPrompts"
    public static let clickActionKey = "VesperSuggestedPromptClickAction"

    public static func readEnabled(from defaults: UserDefaults = .standard) -> Bool {
        if let stored = defaults.object(forKey: enabledKey) as? Bool {
            return stored
        }
        return true
    }

    public static func writeEnabled(_ enabled: Bool, to defaults: UserDefaults = .standard) {
        defaults.set(enabled, forKey: enabledKey)
    }

    public static func readClickAction(from defaults: UserDefaults = .standard) -> ClickAction {
        guard let raw = defaults.string(forKey: clickActionKey),
              let action = ClickAction(rawValue: raw) else {
            return .send
        }
        return action
    }

    public static func writeClickAction(_ action: ClickAction, to defaults: UserDefaults = .standard) {
        defaults.set(action.rawValue, forKey: clickActionKey)
    }
}

/// Active follow-up suggestions anchored to the latest idle assistant reply.
public struct ActiveSuggestedPrompts: Sendable, Equatable {
    public let messageId: String
    public let items: [API.ChatSuggestedPrompt]

    public init(messageId: String, items: [API.ChatSuggestedPrompt]) {
        self.messageId = messageId
        self.items = items
    }
}

/// Shared typography sizing for the suggested follow-up prompts rail, tied to both
/// Settings → Appearance → Interface text size (`typeScale`) and Content text size (`contentScale`).
public enum ChatSuggestedPromptsTypography: Sendable {
    /// Resolves the effective text scale from Vesper's shared Appearance settings.
    /// Honors whichever setting the user adjusted away from 100%, preferring the larger scale
    /// when both are scaled up (or the smaller scale when both are scaled down).
    public static func effectiveScale(typeScale: Double, contentScale: Double) -> Double {
        let safeType = typeScale.isFinite && typeScale > 0 ? typeScale : 1.0
        let safeContent = contentScale.isFinite && contentScale > 0 ? contentScale : 1.0
        let typeCustomized = abs(safeType - 1.0) >= 0.001
        let contentCustomized = abs(safeContent - 1.0) >= 0.001
        if !contentCustomized { return safeType }
        if !typeCustomized { return safeContent }
        if safeType < 1.0 && safeContent < 1.0 {
            return min(safeType, safeContent)
        }
        return max(safeType, safeContent)
    }

    public static func effectiveScale(for theme: ThemeTokens) -> Double {
        effectiveScale(typeScale: theme.typeScale, contentScale: theme.contentScale)
    }

    public static func headerFontSize(scale: Double) -> Double {
        (11.5 * scale * 2).rounded() / 2
    }

    public static func titleFontSize(scale: Double, compact: Bool = false) -> Double {
        let base = compact ? 13.0 : 13.5
        return (base * scale * 2).rounded() / 2
    }

    public static func subtitleFontSize(scale: Double, compact: Bool = false) -> Double {
        let base = compact ? 11.5 : 12.0
        return (base * scale * 2).rounded() / 2
    }

    public static func actionLabelFontSize(scale: Double) -> Double {
        (11.0 * scale * 2).rounded() / 2
    }

    public static func iconFontSize(scale: Double) -> Double {
        max(10.0, (11.0 * scale * 2).rounded() / 2)
    }

    public static func actionBadgeSize(scale: Double) -> Double {
        max(22.0, (24.0 * scale).rounded())
    }

    /// Minimum width per card in the horizontal multi-column layout before switching to stacked rows.
    public static func minColumnWidth(scale: Double) -> Double {
        (195.0 * min(max(scale, 0.85), 1.35)).rounded()
    }
}

/// Pure gating and formatting logic shared by macOS (`ChatTranscriptView`) and iOS (`ChatDetailView`)
/// for the chat-bottom follow-up suggestion rail.
public enum ChatSuggestedPromptsLogic {
    public static let maxItems = 3

    /// Resolves the follow-up prompts that should currently be shown at the bottom of the chat, or `nil`
    /// when suppressed (disabled, sending, running/failed/archived, user typing when requested, queued
    /// follow-ups/plan occupying attention, dismissed for this message, or the latest message is not an
    /// assistant reply).
    public static func active(
        messages: [API.ChatMessage],
        sessionState: API.ChatState?,
        archived: Bool,
        hasDraftText: Bool = false,
        isSending: Bool = false,
        hasQueuedFollowups: Bool,
        hasLivePlan: Bool,
        dismissedMessageId: String?,
        enabled: Bool
    ) -> ActiveSuggestedPrompts? {
        guard enabled,
              !isSending,
              sessionState != .running,
              sessionState != .failed,
              !archived,
              !hasDraftText,
              !hasQueuedFollowups,
              !hasLivePlan else {
            return nil
        }
        guard let latest = messages.last(where: { $0.role != .system }),
              latest.role == .assistant,
              dismissedMessageId != latest.id,
              let raw = latest.suggestedPrompts,
              !raw.isEmpty else {
            return nil
        }
        if hasInteractivePromptFence(latest.bodyMd) {
            return nil
        }
        let cleaned = raw.compactMap { item -> API.ChatSuggestedPrompt? in
            let label = compactLine(item.label)
            let prompt = item.prompt.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !label.isEmpty, !prompt.isEmpty else { return nil }
            let subtitle = item.subtitle.map(compactLine).flatMap { $0.isEmpty ? nil : $0 }
            return API.ChatSuggestedPrompt(label: label, prompt: prompt, subtitle: subtitle)
        }
        let capped = Array(cleaned.prefix(maxItems))
        guard !capped.isEmpty else { return nil }
        return ActiveSuggestedPrompts(messageId: latest.id, items: capped)
    }

    /// Second-line preview shown beneath a suggestion card's title. Uses `subtitle` when provided,
    /// falling back to a single-line preview of `prompt` when it differs from `label`.
    public static func subtitlePreview(for item: API.ChatSuggestedPrompt) -> String? {
        let label = compactLine(item.label)
        if let sub = item.subtitle.map(compactLine), !sub.isEmpty,
           sub.caseInsensitiveCompare(label) != .orderedSame {
            return sub
        }
        let promptLine = compactLine(item.prompt)
        if !promptLine.isEmpty, promptLine.caseInsensitiveCompare(label) != .orderedSame {
            return promptLine
        }
        return nil
    }

    /// True when a fenced code block's info string identifies a `followups` block.
    public static func isFollowupsFence(_ info: String?) -> Bool {
        firstInfoToken(info) == "followups"
    }

    /// True when markdown contains a fenced `choices` or `ask` block that already asks the user to respond.
    public static func hasInteractivePromptFence(_ markdown: String) -> Bool {
        guard markdown.contains("```") || markdown.contains("~~~") else { return false }
        let lines = markdown.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        var openChar: Character?
        var openLen = 0
        for line in lines {
            let trimmed = line.drop(while: { $0 == " " || $0 == "\t" })
            guard let first = trimmed.first, first == "`" || first == "~" else { continue }
            let runLen = trimmed.prefix(while: { $0 == first }).count
            guard runLen >= 3 else { continue }
            let rest = trimmed.dropFirst(runLen).trimmingCharacters(in: .whitespaces)
            if let active = openChar {
                if first == active && runLen >= openLen && rest.isEmpty {
                    openChar = nil
                    openLen = 0
                }
            } else {
                if first == "`" && rest.contains("`") { continue }
                let lang = firstInfoToken(rest)
                if lang == "choices" || lang == "ask" {
                    return true
                }
                openChar = first
                openLen = runLen
            }
        }
        return false
    }

    private static func firstInfoToken(_ info: String?) -> String {
        guard let info else { return "" }
        return info
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .split(whereSeparator: { $0.isWhitespace })
            .first
            .map { String($0).lowercased() } ?? ""
    }

    private static func compactLine(_ text: String) -> String {
        text
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .split(whereSeparator: { $0.isWhitespace || $0.isNewline })
            .joined(separator: " ")
    }
}
