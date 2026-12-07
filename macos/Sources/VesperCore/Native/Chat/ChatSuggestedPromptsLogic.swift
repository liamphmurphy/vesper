import Foundation
import VesperClient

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
    public static func effectiveScale(typeScale: Double, contentScale: Double) -> Double {
        ccChatSuggestedPromptsEffectiveScale(typeScale: typeScale, contentScale: contentScale)
    }

    public static func effectiveScale(for theme: ThemeTokens) -> Double {
        effectiveScale(typeScale: theme.typeScale, contentScale: theme.contentScale)
    }

    public static func headerFontSize(scale: Double) -> Double {
        ccChatSuggestedPromptsSizes(scale: scale).headerFontSize
    }

    public static func titleFontSize(scale: Double, compact: Bool = false) -> Double {
        let sizes = ccChatSuggestedPromptsSizes(scale: scale)
        return compact ? sizes.titleFontSizeCompact : sizes.titleFontSize
    }

    public static func subtitleFontSize(scale: Double, compact: Bool = false) -> Double {
        let sizes = ccChatSuggestedPromptsSizes(scale: scale)
        return compact ? sizes.subtitleFontSizeCompact : sizes.subtitleFontSize
    }

    public static func actionLabelFontSize(scale: Double) -> Double {
        ccChatSuggestedPromptsSizes(scale: scale).actionLabelFontSize
    }

    public static func iconFontSize(scale: Double) -> Double {
        ccChatSuggestedPromptsSizes(scale: scale).iconFontSize
    }

    public static func actionBadgeSize(scale: Double) -> Double {
        ccChatSuggestedPromptsSizes(scale: scale).actionBadgeSize
    }

    /// Minimum width per card in the horizontal multi-column layout before switching to stacked rows.
    public static func minColumnWidth(scale: Double) -> Double {
        ccChatSuggestedPromptsSizes(scale: scale).minColumnWidth
    }
}

/// Pure gating and formatting logic shared by macOS (`ChatTranscriptView`) and iOS (`ChatDetailView`)
/// for the chat-bottom follow-up suggestion rail.
public enum ChatSuggestedPromptsLogic {
    public static let maxItems = 3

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
        let rustState: CcChatFollowupState? = sessionState.map {
            switch $0 {
            case .idle: .idle
            case .running: .running
            case .failed: .failed
            default: .other
            }
        }
        let rustMessages = messages.map { msg in
            let role: CcChatMessageRole = switch msg.role {
            case .user: .user
            case .assistant: .assistant
            default: .system
            }
            return CcChatSuggestedPromptMessageInput(
                id: msg.id,
                role: role,
                bodyMd: msg.bodyMd,
                suggestedPrompts: msg.suggestedPrompts?.map {
                    CcChatSuggestedPromptItem(label: $0.label, prompt: $0.prompt, subtitle: $0.subtitle)
                }
            )
        }
        guard let rust = ccChatSuggestedPromptsActive(query: CcChatSuggestedPromptsQuery(
            messages: rustMessages,
            sessionState: rustState,
            archived: archived,
            hasDraftText: hasDraftText,
            isSending: isSending,
            hasQueuedFollowups: hasQueuedFollowups,
            hasLivePlan: hasLivePlan,
            dismissedMessageId: dismissedMessageId,
            enabled: enabled
        )) else {
            return nil
        }
        return ActiveSuggestedPrompts(
            messageId: rust.messageId,
            items: rust.items.map {
                API.ChatSuggestedPrompt(label: $0.label, prompt: $0.prompt, subtitle: $0.subtitle)
            }
        )
    }

    public static func subtitlePreview(for item: API.ChatSuggestedPrompt) -> String? {
        ccChatSuggestedPromptsSubtitlePreview(
            item: CcChatSuggestedPromptItem(label: item.label, prompt: item.prompt, subtitle: item.subtitle)
        )
    }

    public static func isFollowupsFence(_ info: String?) -> Bool {
        ccChatSuggestedPromptsIsFollowupsFence(info: info)
    }

    public static func hasInteractivePromptFence(_ markdown: String) -> Bool {
        ccChatSuggestedPromptsHasInteractiveFence(markdown: markdown)
    }
}
