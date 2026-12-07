import Foundation
import VesperClient

// MARK: - Slash Commands (`web/lib/chat-commands.ts`)

public typealias ChatSlashCommand = CcChatSlashCommand

extension CcChatSlashCommand: Identifiable {
    public var id: String { name }

    public static let all: [ChatSlashCommand] = ccChatComposerSlashCommands()

    public static func named(_ name: String) -> ChatSlashCommand? {
        let lower = name.lowercased()
        return all.first { $0.name == lower }
    }
}

public typealias ChatParsedCommand = CcChatParsedCommand
public typealias ChatCommandMenuState = CcChatCommandMenuState

public typealias ChatCompareOption = CcChatCompareOption

extension CcChatCompareOption: Identifiable {
    public var id: String { "\(harness):\(model)" }
}

public typealias ChatCompareResolution = CcChatCompareResolution
public typealias ChatThinkingToggleResolution = CcChatThinkingToggleResolution

/// Persistent preference for streaming reasoning blocks inline in Chat transcripts (`false` by default).
public enum ChatLiveThinkingPreference {
    public static let defaultsKey = "VesperShowLiveThinking"

    public static func read(from defaults: UserDefaults = .standard) -> Bool {
        defaults.bool(forKey: defaultsKey)
    }

    public static func write(_ enabled: Bool, to defaults: UserDefaults = .standard) {
        defaults.set(enabled, forKey: defaultsKey)
    }
}

public enum ChatSlashCommandLogic {
    public static let docDraft = "Create a doc: "

    public static func designRequest(_ brief: String) -> String {
        ccChatComposerDesignRequest(brief: brief)
    }

    /// A message starting with `//` is sent as literal text minus the first slash.
    public static func literalBody(_ text: String) -> String {
        ccChatComposerLiteralBody(text: text)
    }

    /// Single-line `/command [arg]` parser matching `web/lib/chat-commands.ts`.
    public static func parseCommand(_ text: String) -> ChatParsedCommand? {
        ccChatComposerParseCommand(text: text)
    }

    /// Active completion state for the composer's `/` menu, or `nil` when closed.
    public static func commandMenu(for text: String) -> ChatCommandMenuState? {
        ccChatComposerCommandMenu(text: text)
    }

    public static func matchingCommands(query: String, isRunning: Bool = false) -> [ChatSlashCommand] {
        _ = isRunning
        return ccChatComposerMatchingCommands(query: query)
    }

    public static func applyCommandCompletion(_ command: ChatSlashCommand) -> String {
        ccChatComposerApplyCommandCompletion(name: command.name, hasArgs: command.args != nil)
    }

    public static func applyArgumentCompletion(commandName: String, argument: String) -> String {
        ccChatComposerApplyArgumentCompletion(commandName: commandName, argument: argument)
    }

    /// Parses `/compare <model|harness> [question]` against candidate models.
    public static func resolveCompareTarget(options: [ChatCompareOption], raw: String) -> ChatCompareResolution {
        ccChatComposerResolveCompareTarget(options: options, raw: raw)
    }

    /// Parses `/thinking [on|off]` against the current `showLiveThinking` preference.
    public static func resolveThinkingToggle(raw: String, current: Bool) -> ChatThinkingToggleResolution {
        ccChatComposerResolveThinkingToggle(raw: raw, current: current)
    }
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

public struct ChatMentionTrigger: Sendable, Equatable, Hashable {
    public let query: String
    public let utf16Location: Int
    public let utf16Length: Int

    public init(query: String, utf16Location: Int, utf16Length: Int) {
        self.query = query
        self.utf16Location = utf16Location
        self.utf16Length = utf16Length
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

// MARK: - Attachment Queue & Validation (`web/lib/attachments.ts`)

public enum ChatAttachmentRules {
    public static let maxBytes = 25 * 1024 * 1024
    public static let maxCount = 5
    public static let allowedExtensions: [String] = [
        "pdf", "png", "jpg", "jpeg", "gif", "webp", "txt", "md", "csv", "json", "zip",
    ]
    private static let imageExtensions: Set<String> = ["png", "jpg", "jpeg", "gif", "webp"]

    public static func fileExtension(for filename: String) -> String {
        ccChatComposerFileExtension(filename: filename)
    }

    public static func problem(filename: String, sizeBytes: Int) -> String? {
        ccChatComposerAttachmentProblem(filename: filename, sizeBytes: Int64(sizeBytes))
    }

    public static func canAdd(currentCount: Int, filename: String, sizeBytes: Int) -> String? {
        ccChatComposerAttachmentCanAdd(currentCount: Int64(currentCount), filename: filename, sizeBytes: Int64(sizeBytes))
    }

    public static func pastedImageName(contentType: String, index: Int) -> String {
        ccChatComposerPastedImageName(contentType: contentType, index: Int64(index))
    }

    public static func badge(for filename: String) -> String {
        ccChatComposerAttachmentBadge(filename: filename)
    }

    public static func mimeType(for filename: String) -> String {
        ccChatComposerAttachmentMimeType(filename: filename)
    }

    /// Supported clipboard/drag image UTI identifiers in preference order.
    public static let pastedImageTypeIdentifiers: [String] = [
        "public.png",
        "public.jpeg",
        "com.compuserve.gif",
        "org.webmproject.webp",
        "public.tiff",
        "public.heic",
    ]

    /// Direct upload MIME type for an image UTI that the server accepts as-is, or `nil` when
    /// the raw bytes should be transcoded to PNG first (e.g. TIFF, HEIC).
    public static func directMimeType(forImageTypeIdentifier uti: String) -> String? {
        ccChatComposerDirectImageMimeType(uti: uti)
    }
}

public struct ChatComposerAttachment: Sendable, Equatable, Identifiable {
    public enum UploadState: Sendable, Equatable {
        case pending
        case uploading
        case uploaded(id: String)
        case failed(String)
    }

    public let id: String
    public var filename: String
    public var contentType: String
    public var sizeBytes: Int
    public var localURL: URL?
    public var uploadState: UploadState

    public var uploadedId: String? {
        if case .uploaded(let id) = uploadState { return id }
        return nil
    }

    public var badge: String { ChatAttachmentRules.badge(for: filename) }

    public var isImage: Bool { contentType.lowercased().hasPrefix("image/") }

    public init(
        id: String = UUID().uuidString,
        filename: String,
        contentType: String,
        sizeBytes: Int,
        localURL: URL? = nil,
        uploadState: UploadState = .pending
    ) {
        self.id = id
        self.filename = filename
        self.contentType = contentType
        self.sizeBytes = sizeBytes
        self.localURL = localURL
        self.uploadState = uploadState
    }
}

// MARK: - Context Chips & Work/Knowledge Serialization

public typealias ChatKnowledgePassage = CcChatKnowledgePassage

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
        self.key = [kind.rawValue, refId ?? refKey ?? label, anchor ?? ""].joined(separator: ":")
    }

    public var asAPIContextRef: API.ChatContextRef? {
        switch kind {
        case .artifact: API.ChatContextRef(id: refId, kind: .artifact)
        case .section: API.ChatContextRef(anchor: anchor, id: refId, kind: .section)
        case .page: API.ChatContextRef(id: refId, kind: .page)
        case .canvas: API.ChatContextRef(id: refId, kind: .canvas)
        case .recording: API.ChatContextRef(id: refId, kind: .recording)
        case .mail: API.ChatContextRef(id: refId, kind: .mail)
        case .calendar: API.ChatContextRef(id: refId, kind: .calendar)
        case .annotation: API.ChatContextRef(id: refId, kind: .annotation)
        case .sheet: API.ChatContextRef(id: refId, kind: .sheet)
        case .knowledgePage, .knowledgeFolder: nil
        }
    }

    public var sfSymbol: String {
        switch kind {
        case .page, .knowledgePage: return "doc.text"
        case .knowledgeFolder: return "folder"
        case .recording: return "waveform"
        case .mail: return "envelope"
        case .calendar: return "calendar"
        case .annotation: return "highlighter"
        case .sheet: return "tablecells"
        case .canvas: return "rectangle.on.rectangle"
        case .section: return "number"
        case .artifact: return "doc.richtext"
        }
    }
}

/// Active `[[query` inline context-pinning trigger detected at the composer caret.
public struct ChatWikiLinkTrigger: Sendable, Equatable {
    public let startUTF16: Int
    public let endUTF16: Int
    public let query: String

    public init(startUTF16: Int, endUTF16: Int, query: String) {
        self.startUTF16 = startUTF16
        self.endUTF16 = endUTF16
        self.query = query
    }
}

public enum ChatComposerContextLogic {
    public static let maxContextRefs = 20

    /// Detects an open `[[query` token ending at `cursorUTF16` (no closing `]]` or newline).
    public static func detectWikiLinkTrigger(in text: String, cursorUTF16: Int) -> ChatWikiLinkTrigger? {
        ccChatComposerDetectWikiLinkTrigger(text: text, cursorUtf16: Int64(cursorUTF16)).map {
            ChatWikiLinkTrigger(startUTF16: Int($0.startUtf16), endUTF16: Int($0.endUtf16), query: $0.query)
        }
    }

    /// Removes the `[[query` token from `text` after a context chip is selected.
    public static func stripWikiLinkTrigger(_ trigger: ChatWikiLinkTrigger, from text: String) -> (text: String, cursorUTF16: Int) {
        let res = ccChatComposerStripWikiLinkTrigger(
            text: text,
            startUtf16: Int64(trigger.startUTF16),
            endUtf16: Int64(trigger.endUTF16)
        )
        return (res.text, Int(res.cursorUtf16))
    }

    /// Maps a `SemanticRelatedItem` from workspace search into an attachable `ChatContextChip`.
    public static func chip(from item: SemanticRelatedItem) -> ChatContextChip? {
        let label = item.title.isEmpty ? RelatedContextLogic.kindDisplayName(item.kind) : item.title
        switch item.kind {
        case "page":
            return ChatContextChip(kind: .page, label: label, refId: item.id, refKey: item.subtitle)
        case "recording":
            return ChatContextChip(kind: .recording, label: label, refId: item.id)
        case "mail":
            return ChatContextChip(kind: .mail, label: label, refId: item.id)
        case "calendar":
            return ChatContextChip(kind: .calendar, label: label, refId: item.id)
        case "annotation":
            return ChatContextChip(kind: .annotation, label: label, refId: item.id)
        case "sheet":
            return ChatContextChip(kind: .sheet, label: label, refId: item.id)
        default:
            return nil
        }
    }

    public static func addChip(_ chip: ChatContextChip, to chips: [ChatContextChip]) -> [ChatContextChip] {
        guard chips.count < maxContextRefs, !chips.contains(where: { $0.key == chip.key }) else { return chips }
        return chips + [chip]
    }

    public static func removeChip(key: String, from chips: [ChatContextChip]) -> [ChatContextChip] {
        chips.filter { $0.key != key }
    }

    public static func toAPIContextRefs(_ chips: [ChatContextChip]) -> [API.ChatContextRef]? {
        let refs = chips.compactMap(\.asAPIContextRef)
        return refs.isEmpty ? nil : refs
    }

    public static func withKnowledgeContext(
        _ body: String,
        viewingPagePath: String? = nil,
        attachedPages: [String] = [],
        attachedFolders: [String] = [],
        passages: [ChatKnowledgePassage] = []
    ) -> String {
        ccChatComposerWithKnowledgeContext(
            body: body,
            viewingPagePath: viewingPagePath,
            attachedPages: attachedPages,
            attachedFolders: attachedFolders,
            passages: passages
        )
    }

    /// Appends knowledge-context markers from active chips onto `typed`.
    public static func serializeBody(_ typed: String, chips: [ChatContextChip], passages: [ChatKnowledgePassage] = []) -> String {
        let knowledgeViewing = chips.first(where: { $0.kind == .knowledgePage && $0.pinned })?.label
        let knowledgePages = chips.filter { $0.kind == .knowledgePage && !$0.pinned }.map(\.label)
        let knowledgeFolders = chips.filter { $0.kind == .knowledgeFolder }.map(\.label)

        return withKnowledgeContext(
            typed,
            viewingPagePath: knowledgeViewing,
            attachedPages: knowledgePages,
            attachedFolders: knowledgeFolders,
            passages: passages
        )
    }
}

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

/// Text another screen asks a composer to draft without sending, such as Knowledge's
/// Ask a Persona PDF request. `token` grows with each request so a repeat is applied again.
public struct ChatComposerPrefill: Sendable, Equatable {
    public let token: Int
    public let text: String

    public init(token: Int, text: String) {
        self.token = token
        self.text = text
    }

    /// The draft after applying `prefill`: it fills an empty draft, is skipped when the draft
    /// already holds it, and otherwise follows what the person typed after a blank line.
    public static func merge(_ prefill: String, into draft: String) -> String {
        ccChatComposerMergePrefill(prefill: prefill, draft: draft)
    }
}

// MARK: - Send Modes & Harness Usage Formatting

public typealias ChatSendMode = CcChatSendMode

extension CcChatSendMode: CaseIterable, Identifiable {
    public static var allCases: [CcChatSendMode] {
        [.send, .queue, .steer, .aside, .interrupt]
    }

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

    /// Cycles through `runningModes` (Tab / Shift+Tab while a reply is running).
    public func cycled(backward: Bool = false) -> ChatSendMode {
        ccChatSendModeCycled(mode: self, backward: backward)
    }

    public static let runningModes: [ChatSendMode] = [.queue, .steer, .aside, .interrupt]
}

public enum ChatComposerSendLogic {
    public static func resolveSendMode(
        isRunning: Bool,
        preferredWhileRunning: ChatSendMode,
        parsedCommand: ChatParsedCommand?
    ) -> ChatSendMode {
        ccChatComposerResolveSendMode(
            isRunning: isRunning,
            preferredWhileRunning: preferredWhileRunning,
            parsedCommandName: parsedCommand?.name
        )
    }

    /// Queue, steer, and aside endpoints carry text only; interrupt and ordinary send accept attachments, context chips, and research mode.
    public static func textOnlyValidationError(
        mode: ChatSendMode,
        hasAttachments: Bool,
        hasContextChips: Bool,
        researchMode: Bool
    ) -> String? {
        ccChatComposerTextOnlyValidationError(
            mode: mode,
            hasAttachments: hasAttachments,
            hasContextChips: hasContextChips,
            researchMode: researchMode
        )
    }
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

    public static func isOfflineTier(_ caps: API.HarnessCapabilities?) -> Bool {
        caps?.offlineTier ?? false
    }

    public static func modeLabel(_ mode: ChatSendMode, supportsSteer: Bool) -> String {
        ccChatCapabilityModeLabel(mode: mode, supportsSteer: supportsSteer)
    }

    public static func actionLabel(_ mode: ChatSendMode, supportsSteer: Bool) -> String {
        ccChatCapabilityActionLabel(mode: mode, supportsSteer: supportsSteer)
    }

    public static func modeHint(_ mode: ChatSendMode, supportsSteer: Bool) -> String {
        ccChatCapabilityModeHint(mode: mode, supportsSteer: supportsSteer)
    }

    public static func placeholder(_ mode: ChatSendMode, personaName: String, supportsSteer: Bool) -> String {
        ccChatCapabilityPlaceholder(mode: mode, personaName: personaName, supportsSteer: supportsSteer)
    }

    public static func attachmentHelpText(supportsVision: Bool) -> String {
        ccChatCapabilityAttachmentHelp(supportsVision: supportsVision)
    }

    public static func liveDiffStatusText(isRunning: Bool, supportsSteer: Bool) -> String {
        ccChatCapabilityLiveDiffStatus(isRunning: isRunning, supportsSteer: supportsSteer)
    }

    public static func diffLineSteerHelpText(path: String, line: Int, supportsSteer: Bool) -> String {
        ccChatCapabilityDiffLineSteerHelp(path: path, line: Int64(line), supportsSteer: supportsSteer)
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

public typealias ChatDictationAnchor = CcChatDictationAnchor

public enum ChatComposerDictationLogic {
    /// Minimum press duration (seconds) that activates press-and-hold push-to-talk.
    public static let holdThresholdSeconds: TimeInterval = 0.28

    public typealias ReleaseAction = CcChatDictationReleaseAction

    /// Resolves mic button release between press-and-hold push-to-talk and tap-to-toggle.
    public static func releaseAction(
        elapsedSeconds: TimeInterval,
        wasListeningBeforePress: Bool
    ) -> ReleaseAction {
        ccChatDictationReleaseAction(
            elapsedSeconds: elapsedSeconds,
            wasListeningBeforePress: wasListeningBeforePress
        )
    }

    /// Splits `text` at a UTF-16 cursor offset (clamped to valid bounds) into prefix and suffix.
    public static func anchor(in text: String, cursorUTF16: Int) -> ChatDictationAnchor {
        ccChatDictationAnchor(text: text, cursorUtf16: Int64(cursorUTF16))
    }

    /// Composes `anchor` with `spoken` text, adding separating spaces only when adjacent text
    /// doesn't already have whitespace, and returns the updated text plus the UTF-16 cursor
    /// offset immediately after `spoken`.
    public static func compose(anchor: ChatDictationAnchor, spoken: String) -> (text: String, cursorUTF16: Int) {
        let rust = ccChatDictationCompose(anchor: anchor, spoken: spoken)
        return (rust.text, Int(rust.cursorUtf16))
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

// MARK: - Multi-Persona Roundtable (`/roundtable`)

public typealias ChatRoundtableResolution = CcChatRoundtableResolution

public enum ChatRoundtableLogic {
    /// Builds a structured multi-persona roundtable prompt from `/roundtable [@A @B] <topic>`.
    /// Mentions each participating persona so server routing queues them sequentially, and
    /// includes an explicit relay cap phrase matching the participant count.
    public static func buildPrompt(
        raw: String,
        allPersonaNames: [String],
        participantNames: [String]
    ) -> ChatRoundtableResolution {
        ccChatComposerRoundtableBuildRaw(
            raw: raw,
            allPersonaNames: allPersonaNames,
            participantNames: participantNames
        )
    }

    public static func buildPrompt(selectedNames: [String], topic: String) -> ChatRoundtableResolution {
        ccChatComposerRoundtableBuildSelected(selectedNames: selectedNames, topic: topic)
    }
}

// MARK: - Model & Reasoning Effort Picker

public struct ChatModelEffortState: Equatable, Sendable {
    public let availableGroups: [API.ChatHarnessModels]
    public let currentModelId: String?
    public let currentModel: API.ChatModel?
    public let currentEffort: API.ChatEffort?
    public let availableEfforts: [API.ChatEffort]
    public let pillLabel: String
}

public struct ChatModelSelectionResult: Equatable, Sendable {
    public let harness: API.Harness
    public let model: String
    public let effort: API.ChatEffort?
    public let shouldDismiss: Bool
}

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

/// Pure width-aware layout solver for `ChatComposerView.controlsBar`.
///
/// Keeps all controls on one left/right-split row whenever they fit (preserving the wide
/// `ChatScreen` layout), and switches to semantic wrapped rows when the container is narrower
/// (right-rail side chats, popped-out inspectors, or narrow windows) so controls never clip or
/// push the composer wider than its column.
public enum ChatComposerControlsLayoutLogic {
    public typealias ControlGroup = CcChatControlGroup
    public typealias Item = CcChatControlItem
    public typealias Frame = CcChatControlFrame
    public typealias Result = CcChatControlLayoutResult

    public static func layout(
        items: [Item],
        availableWidth: Double?,
        spacing: Double = 6,
        rowSpacing: Double = 6,
        minGap: Double = 8
    ) -> Result {
        ccChatComposerControlsLayout(
            items: items,
            availableWidth: availableWidth,
            spacing: spacing,
            rowSpacing: rowSpacing,
            minGap: minGap
        )
    }
}

extension CcChatControlFrame {
    public var maxX: Double { x + width }
    public var maxY: Double { y + height }
}
