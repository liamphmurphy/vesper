import Foundation
import VesperClient

// MARK: - Slash Commands

public typealias ChatSlashCommand = CcChatSlashCommand

extension CcChatSlashCommand: Identifiable {
    public var id: String { name }

    public static let all: [ChatSlashCommand] = ccChatComposerSlashCommands()

    public static func named(_ name: String) -> ChatSlashCommand? {
        let lower = name.lowercased()
        return all.first { $0.name == lower }
    }
}

extension CcChatCompareOption: Identifiable {
    public var id: String { "\(harness):\(model)" }
}

// MARK: - @persona Mention Completion

public typealias ChatMentionCandidate = CcChatMentionCandidate

extension CcChatMentionCandidate: Identifiable {
    public init(id: String, name: String) {
        self.init(id: id, name: name, handle: nil, isDefault: false, inChatList: true)
    }

    public init(_ persona: API.Persona) {
        self.init(
            id: persona.id,
            name: persona.name,
            handle: nil,
            isDefault: persona.isDefault,
            inChatList: persona.inChatList
        )
    }
}

public enum ChatMentionLogic {
    /// Detects an active `@query` mention immediately before `cursorUTF16`.
    public static func detectTrigger(in text: String, cursorUTF16: Int) -> ChatMentionTrigger? {
        ccChatComposerDetectMentionTrigger(text: text, cursorUtf16: Int64(cursorUTF16)).map {
            ChatMentionTrigger(query: $0.query, utf16Location: Int($0.utf16Location), utf16Length: Int($0.utf16Length))
        }
    }

    public static func rankCandidates(
        _ candidates: [ChatMentionCandidate],
        query: String,
        participantIds: Set<String> = []
    ) -> [ChatMentionCandidate] {
        ccChatComposerRankMentionCandidates(
            candidates: candidates,
            query: query,
            participantIds: Array(participantIds)
        )
    }

    public static func insertMention(
        _ candidate: ChatMentionCandidate,
        into text: String,
        trigger: ChatMentionTrigger
    ) -> (text: String, cursorUTF16: Int) {
        let res = ccChatComposerInsertMention(
            candidateName: candidate.name,
            text: text,
            utf16Location: Int64(trigger.utf16Location),
            utf16Length: Int64(trigger.utf16Length)
        )
        return (res.text, Int(res.cursorUtf16))
    }
}

// MARK: - Attachment Queue & Validation

public enum ChatAttachmentRules {
    public static let maxBytes = 25 * 1024 * 1024
    public static let maxCount = 5

    public static func canAdd(currentCount: Int, filename: String, sizeBytes: Int) -> String? {
        ccChatComposerAttachmentCanAdd(currentCount: Int64(currentCount), filename: filename, sizeBytes: Int64(sizeBytes))
    }
}

// MARK: - Context Chips & Work/Knowledge Serialization

public struct ChatContextChip: Codable, Sendable, Equatable, Hashable, Identifiable {
    public enum Kind: String, Codable, Sendable, Hashable {
        case artifact
        case section
        case page
        case canvas
        case recording
        case mail
        case calendar
        case annotation
        case sheet
        case knowledgePage
        case knowledgeFolder
    }

    public var id: String { key }
    public let key: String
    public let kind: Kind
    public let label: String
    public let refId: String?
    public let refKey: String?
    public let anchor: String?
    public let agent: String?
    public let pinned: Bool

    public init(
        kind: Kind,
        label: String,
        refId: String? = nil,
        refKey: String? = nil,
        anchor: String? = nil,
        agent: String? = nil,
        pinned: Bool = false
    ) {
        self.kind = kind
        self.label = label
        self.refId = refId
        self.refKey = refKey
        self.anchor = anchor
        self.agent = agent
        self.pinned = pinned
        self.key = ccChatContextChipKey(
            kind: kind.rawValue, label: label, refId: refId, refKey: refKey, anchor: anchor
        )
    }

    public var sfSymbol: String { ccChatContextChipSymbol(kind: kind.rawValue) }
}

/// Active `[[query` inline context-pinning trigger detected at the composer caret.

// MARK: - Per-Chat Draft Store

public struct ChatComposerDraft: Codable, Sendable, Equatable {
    public var text: String
    public var chips: [ChatContextChip]
    public var updatedAt: Date

    public init(text: String, chips: [ChatContextChip] = [], updatedAt: Date = Date()) {
        self.text = text
        self.chips = chips
        self.updatedAt = updatedAt
    }

    public var isEmpty: Bool {
        text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && chips.isEmpty
    }
}

public final class ChatDraftStore: @unchecked Sendable {
    private let defaults: UserDefaults
    private let keyPrefix: String
    private let lock = NSLock()

    public init(defaults: UserDefaults = .standard, keyPrefix: String = "VesperNativeChatDraft.") {
        self.defaults = defaults
        self.keyPrefix = keyPrefix
    }

    private func storageKey(for chatId: String?) -> String {
        let suffix = (chatId?.isEmpty == false) ? chatId! : "__new__"
        return keyPrefix + suffix
    }

    public func load(chatId: String?) -> ChatComposerDraft? {
        lock.withLock {
            guard let data = defaults.data(forKey: storageKey(for: chatId)) else { return nil }
            return try? JSONDecoder().decode(ChatComposerDraft.self, from: data)
        }
    }

    public func save(_ draft: ChatComposerDraft, chatId: String?) {
        lock.withLock {
            let key = storageKey(for: chatId)
            if draft.isEmpty {
                defaults.removeObject(forKey: key)
                return
            }
            if let data = try? JSONEncoder().encode(draft) {
                defaults.set(data, forKey: key)
            }
        }
    }

    public func clear(chatId: String?) {
        lock.withLock {
            defaults.removeObject(forKey: storageKey(for: chatId))
        }
    }
}

// MARK: - Send Modes & Harness Usage Formatting

public typealias ChatSendMode = CcChatSendMode

extension CcChatSendMode: Identifiable {
    public var rawValue: String {
        switch self {
        case .send: "send"
        case .queue: "queue"
        case .steer: "steer"
        case .aside: "aside"
        case .interrupt: "interrupt"
        }
    }

    public var id: String { rawValue }

    /// Short mode name used for labels and accessibility (matches web `SEND_MODE_LABEL`).
    public var label: String {
        ccChatSendModeMeta(mode: self).label
    }

    /// Action verb shown on the submit button (matches web `sendModeAction`).
    public var actionLabel: String {
        ccChatSendModeMeta(mode: self).actionLabel
    }

    /// Tooltip explaining what sending in this mode does (matches web `SEND_MODE_HINT`).
    public var hint: String {
        ccChatSendModeMeta(mode: self).hint
    }

    /// SF Symbol for the mode switcher pill (matches web `send-modes.tsx` + `SidebarIcons`).
    public var systemImage: String {
        ccChatSendModeMeta(mode: self).systemImage
    }

    /// SF Symbol for the primary submit button (matches web `SendButton` in `reply-tools.tsx`).
    public var sendButtonSystemImage: String {
        ccChatSendModeMeta(mode: self).sendButtonSystemImage
    }

    /// Composer placeholder reflecting the active send mode (matches web `sendModePlaceholder`).
    public func placeholder(personaName: String) -> String {
        ccChatSendModePlaceholder(mode: self, personaName: personaName)
    }

    public static let runningModes: [ChatSendMode] = [.queue, .steer, .aside, .interrupt]
}

/// Pure capability-driven copy and affordance helpers for Chat Composer and
/// Live Turn Workbench so UI controls reflect server-reported harness capabilities
/// honestly without branching on vendor harness names.
public enum ChatHarnessCapabilityLogic {
    public static func capabilities(
        for harness: API.Harness?,
        in harnessModels: [API.ChatHarnessModels]
    ) -> API.HarnessCapabilities? {
        guard let harness else { return nil }
        return harnessModels.first(where: { $0.harness == harness })?.capabilities
    }

    public static func supportsSteer(_ caps: API.HarnessCapabilities?) -> Bool {
        caps?.steer ?? true
    }

    public static func supportsVision(_ caps: API.HarnessCapabilities?) -> Bool {
        caps?.vision ?? true
    }

    public static func offlineTierBadgeSummary(_ caps: API.HarnessCapabilities?) -> String? {
        guard let caps else { return nil }
        return ccChatCapabilityOfflineTierBadge(
            offlineTier: caps.offlineTier,
            vision: caps.vision,
            subagents: caps.subagents,
            steer: caps.steer,
            nativeSkills: caps.nativeSkills
        )
    }
}

public enum ChatHarnessUsageLogic {
    private static func rustActivity(_ activity: API.HarnessActivity) -> CcChatHarnessActivityInput {
        CcChatHarnessActivityInput(
            harness: activity.harness,
            label: activity.label,
            connected: activity.connected,
            usageAvailable: activity.usageAvailable,
            usageChecking: activity.usageChecking,
            limitedUntil: activity.limitedUntil,
            plan: activity.plan,
            running: Int64(activity.running),
            windows: activity.windows.map {
                CcChatUsageWindowInput(
                    id: $0.id,
                    label: $0.label,
                    usedPercent: $0.usedPercent,
                    resetsAt: $0.resetsAt
                )
            }
        )
    }

    public static func compactBadge(for activity: API.HarnessActivity) -> String {
        ccChatHarnessUsageCompactBadge(activity: rustActivity(activity))
    }

    public static func railUsageRows(for activity: API.HarnessActivity, now: Date = Date()) -> [RailUsage] {
        ccChatHarnessUsageRailRows(activity: rustActivity(activity), nowSecs: now.timeIntervalSince1970).map { row in
            let tone: UsageTone = switch row.tone {
            case .normal: .normal
            case .warn: .warn
            case .limited: .limited
            }
            return RailUsage(
                id: row.id,
                title: row.title,
                value: row.value,
                fraction: row.fraction,
                tone: tone,
                unavailable: row.unavailable,
                meta: row.meta,
                sub: row.sub
            )
        }
    }
}

// MARK: - Model & Reasoning Effort Picker

public enum ChatModelEffortPickerLogic {
    public static func effortLabel(_ effort: API.ChatEffort) -> String {
        ccChatPickerEffortLabel(effortRaw: effort.rawValue)
    }

    public static func resolve(
        harnessModels: [API.ChatHarnessModels],
        selectedHarness: API.Harness?,
        selectedModel: String?,
        selectedEffort: API.ChatEffort?,
        sessionHarness: API.Harness?,
        sessionModel: String?,
        sessionEffort: API.ChatEffort?
    ) -> ChatModelEffortState {
        let available = harnessModels.filter { $0.available && !$0.models.isEmpty }
        let currentModelId = selectedModel ?? sessionModel
        let preferredHarness = selectedHarness ?? sessionHarness
        let currentModel: API.ChatModel? = currentModelId.flatMap { id in
            if let harness = preferredHarness,
               let group = available.first(where: { $0.harness == harness }),
               let match = group.models.first(where: { $0.id == id }) {
                return match
            }
            return available.lazy.flatMap(\.models).first(where: { $0.id == id })
        }
        let currentEffort = selectedEffort ?? sessionEffort
        let availableEfforts = currentModel?.efforts ?? API.ChatEffort.allKnown
        let pillLabel = [currentModel?.label ?? currentModelId ?? "Auto", currentEffort.map(effortLabel)]
            .compactMap { $0 }
            .joined(separator: " · ")

        return ChatModelEffortState(
            availableGroups: available,
            currentModelId: currentModelId,
            currentModel: currentModel,
            currentEffort: currentEffort,
            availableEfforts: availableEfforts,
            pillLabel: pillLabel
        )
    }

    public static func selectModel(
        _ model: API.ChatModel,
        harness: API.Harness,
        currentEffort: API.ChatEffort?
    ) -> ChatModelSelectionResult {
        let nextEffort: API.ChatEffort? = if let eff = currentEffort, model.efforts.contains(eff) {
            eff
        } else {
            nil
        }
        return ChatModelSelectionResult(
            harness: harness,
            model: model.id,
            effort: nextEffort,
            shouldDismiss: model.efforts.isEmpty
        )
    }
}

// MARK: - Responsive Composer Controls Layout

extension CcChatControlFrame {
    public var maxX: Double { x + width }
    public var maxY: Double { y + height }
}
