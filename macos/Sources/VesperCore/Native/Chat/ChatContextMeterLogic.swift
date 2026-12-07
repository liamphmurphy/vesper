import Foundation
import VesperClient

public enum ChatContextMeterTone: Sendable, Equatable {
    case neutral
    case warning
    case danger

    fileprivate init(_ rust: CcChatContextMeterTone) {
        switch rust {
        case .neutral: self = .neutral
        case .warning: self = .warning
        case .danger: self = .danger
        }
    }
}

public struct ChatRolloverPreset: Sendable, Equatable, Identifiable {
    public let id: String
    public let label: String
    /// `nil` inherits server default (160k); `0` disables auto-compaction; `> 0` sets an explicit token threshold.
    public let value: Int?

    public init(id: String, label: String, value: Int?) {
        self.id = id
        self.label = label
        self.value = value
    }

    fileprivate init(_ rust: CcChatRolloverPreset) {
        self.init(id: rust.id, label: rust.label, value: rust.value.map(Int.init))
    }
}

public struct ChatContextMeterState: Sendable, Equatable {
    public let tokens: Int
    public let limit: Int
    public let ratio: Double
    public let tone: ChatContextMeterTone
    public let label: String
}

public enum ChatContextBreakdownCategory: String, CaseIterable, Sendable, Equatable, Identifiable {
    case systemPersona
    case memory
    case spaceKnowledge
    case attachmentsTools
    case conversation

    public var id: String { rawValue }

    fileprivate var rust: CcChatContextBreakdownCategory {
        switch self {
        case .systemPersona: .systemPersona
        case .memory: .memory
        case .spaceKnowledge: .spaceKnowledge
        case .attachmentsTools: .attachmentsTools
        case .conversation: .conversation
        }
    }

    fileprivate init(_ rust: CcChatContextBreakdownCategory) {
        switch rust {
        case .systemPersona: self = .systemPersona
        case .memory: self = .memory
        case .spaceKnowledge: self = .spaceKnowledge
        case .attachmentsTools: self = .attachmentsTools
        case .conversation: self = .conversation
        }
    }

    public var label: String {
        ccChatContextBreakdownCategoryLabel(category: rust)
    }
}

public struct ChatContextBreakdownSlice: Sendable, Equatable, Identifiable {
    public var id: String { category.rawValue }
    public let category: ChatContextBreakdownCategory
    public let tokens: Int
    public let share: Double

    public init(category: ChatContextBreakdownCategory, tokens: Int, share: Double) {
        self.category = category
        self.tokens = tokens
        self.share = share
    }
}

public enum ChatContextMeterLogic {
    public static let defaultAutoRolloverTokens = 160_000
    public static let minAutoRolloverTokens = 50_000
    public static let maxAutoRolloverTokens = 1_000_000
    public static let sliderStepTokens = 10_000

    public static let tokenPresets: [ChatRolloverPreset] = [
        ChatRolloverPreset(id: "50k", label: "50k", value: 50_000),
        ChatRolloverPreset(id: "100k", label: "100k", value: 100_000),
        ChatRolloverPreset(id: "250k", label: "250k", value: 250_000),
        ChatRolloverPreset(id: "500k", label: "500k", value: 500_000),
        ChatRolloverPreset(id: "1m", label: "1M", value: 1_000_000),
    ]

    public static let modePresets: [ChatRolloverPreset] =
        modePresets(effectiveDefault: defaultAutoRolloverTokens)

    public static func defaultPresetLabel(effectiveDefault: Int?) -> String {
        ccChatContextDefaultPresetLabel(effectiveDefault: effectiveDefault.map(Int64.init))
    }

    public static func modePresets(effectiveDefault: Int?) -> [ChatRolloverPreset] {
        ccChatContextModePresets(effectiveDefault: effectiveDefault.map(Int64.init))
            .map(ChatRolloverPreset.init)
    }

    public static let presets: [ChatRolloverPreset] =
        [modePresets[0]] + tokenPresets + [modePresets[1]]

    public static func clampedSliderTokens(_ count: Int) -> Int {
        Int(ccChatContextClampedSliderTokens(count: Int64(count)))
    }

    public static func initialSliderTokens(autoRolloverTokens: Int?, effectiveLimit: Int?) -> Int {
        Int(ccChatContextInitialSliderTokens(
            autoRolloverTokens: autoRolloverTokens.map(Int64.init),
            effectiveLimit: effectiveLimit.map(Int64.init)
        ))
    }

    public static func formatTokens(_ count: Int) -> String {
        ccChatContextFormatTokens(count: Int64(count))
    }

    public static func state(contextTokens: Int?, effectiveLimit: Int?) -> ChatContextMeterState {
        let rust = ccChatContextMeterState(
            contextTokens: contextTokens.map(Int64.init),
            effectiveLimit: effectiveLimit.map(Int64.init)
        )
        return ChatContextMeterState(
            tokens: Int(rust.tokens),
            limit: Int(rust.limit),
            ratio: rust.ratio,
            tone: ChatContextMeterTone(rust.tone),
            label: rust.label
        )
    }

    /// Estimates how `contextTokens` is split across System/Persona, Memory, Space/Knowledge,
    /// Attachments/Tools, and Conversation history so the user can see what is filling the window.
    public static func breakdown(
        contextTokens: Int?,
        messages: [API.ChatMessage],
        hasSpace: Bool,
        hasPersona: Bool,
        isTemporary: Bool
    ) -> [ChatContextBreakdownSlice] {
        let inputs = messages.map { msg in
            CcChatContextBreakdownMessageInput(
                bodyMd: msg.bodyMd,
                contextRefCount: Int64(msg.contextRefs?.count ?? 0),
                attachmentSizeBytes: (msg.attachments ?? []).map { Int64($0.sizeBytes) }
            )
        }
        return ccChatContextBreakdown(
            contextTokens: contextTokens.map(Int64.init),
            messages: inputs,
            hasSpace: hasSpace,
            hasPersona: hasPersona,
            isTemporary: isTemporary
        ).map {
            ChatContextBreakdownSlice(
                category: ChatContextBreakdownCategory($0.category),
                tokens: Int($0.tokens),
                share: $0.share
            )
        }
    }
}

public enum ChatReplyFoldingLogic {
    public static let charThreshold = 2400
    public static let lineThreshold = 42

    public static func lineCount(_ bodyMd: String) -> Int {
        Int(ccChatReplyFoldingLineCount(bodyMd: bodyMd))
    }

    public static func isFoldableReply(_ bodyMd: String) -> Bool {
        ccChatReplyFoldingIsFoldable(bodyMd: bodyMd)
    }

    public static func collapsedPreview(_ bodyMd: String, maxLines: Int = 5, maxChars: Int = 420) -> String {
        ccChatReplyFoldingCollapsedPreview(
            bodyMd: bodyMd,
            maxLines: Int64(maxLines),
            maxChars: Int64(maxChars)
        )
    }
}
