import Foundation

// MARK: - Slash Commands (`web/lib/chat-commands.ts`)

public struct ChatSlashCommand: Sendable, Equatable, Hashable, Identifiable {
    public var id: String { name }
    public let name: String
    public let args: String?
    public let hint: String
    public let free: Bool
    public let optionalArg: Bool

    public init(name: String, args: String? = nil, hint: String, free: Bool = false, optionalArg: Bool = false) {
        self.name = name
        self.args = args
        self.hint = hint
        self.free = free
        self.optionalArg = optionalArg
    }

    public static let all: [ChatSlashCommand] = [
        ChatSlashCommand(name: "model", args: "model", hint: "Switch the model for the next message"),
        ChatSlashCommand(name: "effort", args: "effort", hint: "Set the reasoning effort for the next message"),
        ChatSlashCommand(name: "persona", args: "persona", hint: "Start a new chat with another persona"),
        ChatSlashCommand(name: "workflow", args: "workflow", hint: "Run one of your published workflows"),
        ChatSlashCommand(name: "new", hint: "Start a new conversation"),
        ChatSlashCommand(name: "temp", hint: "Start a temporary chat (no memory, auto-pruned after 24h)"),
        ChatSlashCommand(name: "compact", args: "focus", hint: "Compact context onto a fresh window (optional focus)", free: true, optionalArg: true),
        ChatSlashCommand(name: "repo", args: "repository", hint: "Select a repository in this conversation"),
        ChatSlashCommand(name: "memory", hint: "Open your memory"),
        ChatSlashCommand(name: "stop", hint: "Stop the current reply"),
        ChatSlashCommand(name: "steer", args: "guidance", hint: "Steer the current reply mid-turn without discarding work", free: true),
        ChatSlashCommand(name: "aside", args: "question", hint: "Ask about the current reply without stopping it", free: true),
        ChatSlashCommand(name: "queue", args: "message", hint: "Send this once the current reply ends", free: true),
        ChatSlashCommand(name: "design", args: "what to design", hint: "Create a design (flow, diagram or wireframe) beside the chat", free: true),
        ChatSlashCommand(name: "music", args: "what to compose", hint: "Generate a music track in this chat", free: true, optionalArg: true),
        ChatSlashCommand(name: "compare", args: "model", hint: "Get a second opinion from another model without switching this chat"),
        ChatSlashCommand(name: "roundtable", args: "personas & topic", hint: "Ask multiple personas for concise sequential takes", free: true),
        ChatSlashCommand(name: "outline", hint: "Open the thread outline (bookmarks, links, checklists, diffs, files)"),
        ChatSlashCommand(name: "schedule", args: "prompt", hint: "Schedule this conversation or adjust its recurring cadence", free: true, optionalArg: true),
        ChatSlashCommand(name: "thinking", args: "on|off", hint: "Show or hide live thinking blocks inline in the transcript", optionalArg: true),
        ChatSlashCommand(name: "rollback", args: "turn", hint: "Preview and roll back a mutating turn to its pre-turn checkpoint", optionalArg: true),
    ]

    public static func named(_ name: String) -> ChatSlashCommand? {
        let lower = name.lowercased()
        return all.first { $0.name == lower }
    }
}

public struct ChatParsedCommand: Sendable, Equatable, Hashable {
    public let name: String
    public let arg: String

    public init(name: String, arg: String) {
        self.name = name
        self.arg = arg
    }
}

public enum ChatCommandMenuState: Sendable, Equatable, Hashable {
    case command(query: String)
    case arg(name: String, query: String)
}

public struct ChatCompareOption: Sendable, Equatable, Hashable, Identifiable {
    public var id: String { "\(harness):\(model)" }
    public let name: String
    public let harness: String
    public let harnessLabel: String
    public let model: String
    public let modelLabel: String
    public let isDefault: Bool

    public init(
        name: String,
        harness: String,
        harnessLabel: String,
        model: String,
        modelLabel: String,
        isDefault: Bool = false
    ) {
        self.name = name
        self.harness = harness
        self.harnessLabel = harnessLabel
        self.model = model
        self.modelLabel = modelLabel
        self.isDefault = isDefault
    }
}

public enum ChatCompareResolution: Sendable, Equatable {
    case matched(option: ChatCompareOption, question: String)
    case error(String)
}

public enum ChatThinkingToggleResolution: Sendable, Equatable {
    case set(Bool)
    case error(String)
}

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
        "Create a design: \(brief.trimmingCharacters(in: .whitespacesAndNewlines))"
    }

    /// A message starting with `//` is sent as literal text minus the first slash.
    public static func literalBody(_ text: String) -> String {
        text.hasPrefix("//") ? String(text.dropFirst()) : text
    }

    /// Single-line `/command [arg]` parser matching `web/lib/chat-commands.ts`.
    public static func parseCommand(_ text: String) -> ChatParsedCommand? {
        let trimmed = trimTrailingWhitespace(text)
        guard trimmed.hasPrefix("/"), !trimmed.hasPrefix("//"), !trimmed.contains("\n") else { return nil }
        let rest = trimmed.dropFirst()
        guard let first = rest.first, first.isASCII, first.isLetter else { return nil }

        var idx = rest.startIndex
        while idx < rest.endIndex {
            let ch = rest[idx]
            if ch.isASCII && (ch.isLetter || ch.isNumber || ch == "-") {
                idx = rest.index(after: idx)
            } else {
                break
            }
        }
        let name = String(rest[..<idx]).lowercased()
        guard !name.isEmpty else { return nil }

        if idx == rest.endIndex {
            return ChatParsedCommand(name: name, arg: "")
        }
        let sep = rest[idx]
        guard sep == " " || sep == "\t" else { return nil }
        let arg = String(rest[idx...]).trimmingCharacters(in: .whitespaces)
        return ChatParsedCommand(name: name, arg: arg)
    }

    /// Active completion state for the composer's `/` menu, or `nil` when closed.
    public static func commandMenu(for text: String) -> ChatCommandMenuState? {
        guard text.hasPrefix("/"), !text.hasPrefix("//"), !text.contains("\n") else { return nil }
        let rest = text.dropFirst()
        if let sepIdx = rest.firstIndex(where: { $0 == " " || $0 == "\t" }) {
            let name = String(rest[..<sepIdx]).lowercased()
            guard let cmd = ChatSlashCommand.named(name), cmd.args != nil, !cmd.free else { return nil }
            let afterSep = rest[sepIdx...].drop(while: { $0 == " " || $0 == "\t" })
            let query = String(afterSep)
            if cmd.name == "compare", query.contains(where: { $0.isWhitespace }) {
                return nil
            }
            return .arg(name: cmd.name, query: query)
        }
        let query = String(rest)
        guard query.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "-") }) else { return nil }
        return .command(query: query)
    }

    public static func matchingCommands(query: String, isRunning: Bool = false) -> [ChatSlashCommand] {
        let q = query.trimmingCharacters(in: .whitespaces).lowercased()
        let pool = ChatSlashCommand.all.filter { cmd in
            if !isRunning && (cmd.name == "stop" || cmd.name == "steer" || cmd.name == "queue") {
                return true // Keep discoverable; runtime validates active turn.
            }
            return true
        }
        guard !q.isEmpty else { return pool }
        let prefix = pool.filter { $0.name.hasPrefix(q) }
        let contains = pool.filter { !$0.name.hasPrefix(q) && ($0.name.contains(q) || $0.hint.lowercased().contains(q)) }
        return prefix + contains
    }

    public static func applyCommandCompletion(_ command: ChatSlashCommand) -> String {
        command.args != nil ? "/\(command.name) " : "/\(command.name)"
    }

    public static func applyArgumentCompletion(commandName: String, argument: String) -> String {
        let suffix = commandName == "compare" ? " " : ""
        return "/\(commandName) \(argument)\(suffix)"
    }

    /// Parses `/compare <model|harness> [question]` against candidate models.
    public static func resolveCompareTarget(options: [ChatCompareOption], raw: String) -> ChatCompareResolution {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            return .error("Say which model: /compare <model> [question]")
        }
        let lower = trimmed.lowercased()

        let phrases = options.flatMap { option in
            [(option, option.name.lowercased()), (option, option.modelLabel.lowercased())]
        }
        .filter { _, phrase in
            lower == phrase || lower.hasPrefix("\(phrase) ") || lower.hasPrefix("\(phrase)\t")
        }
        .sorted { $0.1.count > $1.1.count }

        if let best = phrases.first {
            let question = String(trimmed.dropFirst(best.1.count)).trimmingCharacters(in: .whitespacesAndNewlines)
            return .matched(option: best.0, question: question)
        }

        let parts = trimmed.split(maxSplits: 1, omittingEmptySubsequences: true, whereSeparator: { $0.isWhitespace })
        let first = String(parts[0])
        let token = first.lowercased()
        let question = parts.count > 1 ? String(parts[1]).trimmingCharacters(in: .whitespacesAndNewlines) : ""

        if let exactModel = options.first(where: { $0.model.lowercased() == token || $0.modelLabel.lowercased() == token }) {
            return .matched(option: exactModel, question: question)
        }
        let exactHarness = options.filter { $0.harness.lowercased() == token || $0.harnessLabel.lowercased() == token }
        if !exactHarness.isEmpty {
            return .matched(option: exactHarness.first(where: \.isDefault) ?? exactHarness[0], question: question)
        }
        if let startsWith = options.first(where: {
            $0.model.lowercased().hasPrefix(token) || $0.modelLabel.lowercased().hasPrefix(token)
                || $0.harness.lowercased().hasPrefix(token) || $0.harnessLabel.lowercased().hasPrefix(token)
        }) {
            return .matched(option: startsWith, question: question)
        }
        if let includes = options.first(where: {
            $0.model.lowercased().contains(token) || $0.modelLabel.lowercased().contains(token)
                || $0.name.lowercased().contains(token)
        }) {
            return .matched(option: includes, question: question)
        }
        return .error("No model matches “\(first)”.")
    }

    /// Parses `/thinking [on|off]` against the current `showLiveThinking` preference.
    /// Empty argument (or `toggle`) flips the current value.
    public static func resolveThinkingToggle(raw: String, current: Bool) -> ChatThinkingToggleResolution {
        let token = raw.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        switch token {
        case "", "toggle":
            return .set(!current)
        case "on", "true", "1", "show", "enable":
            return .set(true)
        case "off", "false", "0", "hide", "disable":
            return .set(false)
        default:
            return .error("Usage: /thinking [on|off]")
        }
    }

    private static func trimTrailingWhitespace(_ s: String) -> String {
        var end = s.endIndex
        while end > s.startIndex {
            let prev = s.index(before: end)
            if s[prev] == " " || s[prev] == "\t" || s[prev] == "\r" || s[prev] == "\n" {
                end = prev
            } else {
                break
            }
        }
        return String(s[..<end])
    }
}

// MARK: - @persona Mention Completion

public struct ChatMentionCandidate: Sendable, Equatable, Hashable, Identifiable {
    public let id: String
    public let name: String
    public let handle: String?
    public let isDefault: Bool
    public let inChatList: Bool

    public init(id: String, name: String, handle: String? = nil, isDefault: Bool = false, inChatList: Bool = true) {
        self.id = id
        self.name = name
        self.handle = handle
        self.isDefault = isDefault
        self.inChatList = inChatList
    }

    public init(_ persona: API.Persona) {
        self.init(
            id: persona.id,
            name: persona.name,
            handle: persona.handle,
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
        let utf16 = text.utf16
        let clamped = max(0, min(cursorUTF16, utf16.count))
        guard clamped > 0 else { return nil }

        let endIdx = utf16.index(utf16.startIndex, offsetBy: clamped)
        let prefix = String(utf16[..<endIdx]) ?? ""

        // Ignore if inside an odd number of backticks on the current line.
        let lineStart = prefix.lastIndex(of: "\n").map { prefix.index(after: $0) } ?? prefix.startIndex
        let currentLine = prefix[lineStart...]
        if currentLine.filter({ $0 == "`" }).count % 2 == 1 { return nil }

        // Walk backwards from end to find `@` preceded by start-of-string or whitespace.
        guard let atIdx = currentLine.lastIndex(of: "@") else { return nil }
        if atIdx > currentLine.startIndex {
            let before = currentLine[currentLine.index(before: atIdx)]
            if !before.isWhitespace && before != "(" && before != "[" {
                return nil
            }
        }
        let querySlice = currentLine[currentLine.index(after: atIdx)...]
        // Stop triggering if query has double spaces or newline.
        if querySlice.contains("\n") || querySlice.contains("  ") { return nil }
        let query = String(querySlice)
        let location = utf16.distance(from: utf16.startIndex, to: atIdx.samePosition(in: utf16) ?? utf16.startIndex)
        return ChatMentionTrigger(query: query, utf16Location: location, utf16Length: clamped - location)
    }

    public static func rankCandidates(
        _ candidates: [ChatMentionCandidate],
        query: String,
        participantIds: Set<String> = []
    ) -> [ChatMentionCandidate] {
        let q = query.trimmingCharacters(in: .whitespaces).lowercased()
        let eligible = candidates.filter { $0.inChatList || participantIds.contains($0.id) }
        guard !q.isEmpty else {
            return eligible.sorted { lhs, rhs in
                let lp = participantIds.contains(lhs.id)
                let rp = participantIds.contains(rhs.id)
                if lp != rp { return lp }
                if lhs.isDefault != rhs.isDefault { return lhs.isDefault }
                return lhs.name.localizedCaseInsensitiveCompare(rhs.name) == .orderedAscending
            }
        }

        func score(_ c: ChatMentionCandidate) -> Int? {
            let name = c.name.lowercased()
            let handle = c.handle?.lowercased() ?? ""
            let isParticipant = participantIds.contains(c.id)
            if name == q || (!handle.isEmpty && handle == q) { return isParticipant ? 0 : 1 }
            if name.hasPrefix(q) { return isParticipant ? 2 : 3 }
            if !handle.isEmpty && handle.hasPrefix(q) { return isParticipant ? 4 : 5 }
            if name.contains(q) || (!handle.isEmpty && handle.contains(q)) { return isParticipant ? 6 : 7 }
            return nil
        }

        return eligible.compactMap { c -> (ChatMentionCandidate, Int)? in
            guard let s = score(c) else { return nil }
            return (c, s)
        }
        .sorted { lhs, rhs in
            if lhs.1 != rhs.1 { return lhs.1 < rhs.1 }
            if lhs.0.isDefault != rhs.0.isDefault { return lhs.0.isDefault }
            return lhs.0.name.localizedCaseInsensitiveCompare(rhs.0.name) == .orderedAscending
        }
        .map(\.0)
    }

    public static func insertMention(
        _ candidate: ChatMentionCandidate,
        into text: String,
        trigger: ChatMentionTrigger
    ) -> (text: String, cursorUTF16: Int) {
        let ns = text as NSString
        let range = NSRange(location: trigger.utf16Location, length: trigger.utf16Length)
        guard range.location >= 0, range.location + range.length <= ns.length else {
            return (text, ns.length)
        }
        let insertion = "@\(candidate.name) "
        let updated = ns.replacingCharacters(in: range, with: insertion)
        return (updated, trigger.utf16Location + (insertion as NSString).length)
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
        guard let dot = filename.lastIndex(of: "."), dot < filename.index(before: filename.endIndex) else {
            return ""
        }
        return String(filename[filename.index(after: dot)...]).lowercased()
    }

    public static func problem(filename: String, sizeBytes: Int) -> String? {
        let ext = fileExtension(for: filename)
        guard allowedExtensions.contains(ext) else { return "type not supported" }
        if sizeBytes <= 0 { return "file is empty" }
        if sizeBytes > maxBytes { return "over 25 MB" }
        return nil
    }

    public static func canAdd(currentCount: Int, filename: String, sizeBytes: Int) -> String? {
        if currentCount >= maxCount { return "at most \(maxCount) attachments per message" }
        return problem(filename: filename, sizeBytes: sizeBytes)
    }

    public static func pastedImageName(contentType: String, index: Int) -> String {
        let parts = contentType.split(separator: "/")
        let rawSubtype = parts.count > 1 ? String(parts[1]) : "png"
        let clean = rawSubtype.split(whereSeparator: { $0 == ";" || $0 == "+" }).first.map(String.init)?.lowercased() ?? "png"
        let ext = clean == "jpeg" ? "jpg" : (clean.isEmpty ? "png" : clean)
        return "pasted-image-\(index).\(ext)"
    }

    public static func badge(for filename: String) -> String {
        let ext = fileExtension(for: filename)
        if imageExtensions.contains(ext) { return "IMG" }
        return allowedExtensions.contains(ext) ? ext.uppercased() : "FILE"
    }

    public static func mimeType(for filename: String) -> String {
        switch fileExtension(for: filename) {
        case "pdf": "application/pdf"
        case "png": "image/png"
        case "jpg", "jpeg": "image/jpeg"
        case "gif": "image/gif"
        case "webp": "image/webp"
        case "txt": "text/plain"
        case "md": "text/markdown"
        case "csv": "text/csv"
        case "json": "application/json"
        case "zip": "application/zip"
        default: "application/octet-stream"
        }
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
        switch uti.lowercased() {
        case "public.png": "image/png"
        case "public.jpeg": "image/jpeg"
        case "com.compuserve.gif": "image/gif"
        case "org.webmproject.webp": "image/webp"
        default: nil
        }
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

public struct ChatKnowledgePassage: Codable, Sendable, Equatable, Hashable {
    public var path: String
    public var excerpt: String

    public init(path: String, excerpt: String) {
        self.path = path
        self.excerpt = excerpt
    }
}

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
        let ns = text as NSString
        let clamped = max(0, min(cursorUTF16, ns.length))
        guard clamped >= 2 else { return nil }
        let prefix = ns.substring(to: clamped)
        guard let openRange = prefix.range(of: "[[", options: .backwards) else { return nil }
        let afterOpen = String(prefix[openRange.upperBound...])
        if afterOpen.contains("]") || afterOpen.contains("\n") {
            return nil
        }
        let startUTF16 = (prefix[..<openRange.lowerBound] as Substring).utf16.count
        return ChatWikiLinkTrigger(startUTF16: startUTF16, endUTF16: clamped, query: afterOpen)
    }

    /// Removes the `[[query` token from `text` after a context chip is selected.
    public static func stripWikiLinkTrigger(_ trigger: ChatWikiLinkTrigger, from text: String) -> (text: String, cursorUTF16: Int) {
        let ns = text as NSString
        let start = max(0, min(trigger.startUTF16, ns.length))
        let end = max(start, min(trigger.endUTF16, ns.length))
        let before = ns.substring(to: start)
        let after = ns.substring(from: end)
        let combined = before + after
        return (combined, start)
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
        var lines: [String] = []
        if let viewing = viewingPagePath?.trimmingCharacters(in: .whitespacesAndNewlines), !viewing.isEmpty {
            lines.append("Viewing page \(viewing).")
        }
        for page in attachedPages where !page.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            lines.append("Attached page \(page).")
        }
        for folder in attachedFolders where !folder.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            lines.append("Attached folder \(folder).")
        }
        for passage in passages where !passage.excerpt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            lines.append("Attached passage from \(passage.path): \(passage.excerpt)")
        }
        guard !lines.isEmpty else { return body }
        let suffix = ChatContextMarker.knowledge + lines.joined(separator: "\n")
        return body.hasSuffix(suffix) ? body : body + suffix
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
        let trimmed = prefill.trimmingCharacters(in: .whitespacesAndNewlines)
        if draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return prefill }
        if draft.contains(trimmed) { return draft }
        return "\(draft)\n\n\(prefill)"
    }
}

// MARK: - Send Modes & Harness Usage Formatting

public enum ChatSendMode: String, Codable, Sendable, CaseIterable, Identifiable {
    case send
    case queue
    case steer
    case aside
    case interrupt

    public var id: String { rawValue }

    /// Short mode name used for labels and accessibility (matches web `SEND_MODE_LABEL`).
    public var label: String {
        switch self {
        case .send: "Send"
        case .queue: "Queue"
        case .steer: "Steer"
        case .aside: "Aside"
        case .interrupt: "Interrupt"
        }
    }

    /// Action verb shown on the submit button (matches web `sendModeAction`).
    public var actionLabel: String {
        switch self {
        case .send: "Send"
        case .queue: "Queue"
        case .steer: "Steer"
        case .aside: "Ask aside"
        case .interrupt: "Interrupt"
        }
    }

    /// Tooltip explaining what sending in this mode does (matches web `SEND_MODE_HINT`).
    public var hint: String {
        switch self {
        case .send: "Send message"
        case .queue: "Send this once the current reply ends"
        case .steer: "Steer the active reply mid-turn without losing progress"
        case .aside: "Ask about the current reply without stopping it"
        case .interrupt: "Stop the reply and answer this together with your last message"
        }
    }

    /// SF Symbol for the mode switcher pill (matches web `send-modes.tsx` + `SidebarIcons`).
    public var systemImage: String {
        switch self {
        case .send: "arrow.up"
        case .queue: "clock"
        case .steer: "safari"
        case .aside: "arrow.triangle.branch"
        case .interrupt: "bolt"
        }
    }

    /// SF Symbol for the primary submit button (matches web `SendButton` in `reply-tools.tsx`).
    public var sendButtonSystemImage: String {
        switch self {
        case .send, .queue: "arrow.up"
        case .steer: "safari"
        case .aside: "arrow.triangle.branch"
        case .interrupt: "bolt"
        }
    }

    /// Composer placeholder reflecting the active send mode (matches web `sendModePlaceholder`).
    public func placeholder(personaName: String) -> String {
        switch self {
        case .send:
            "Message \(personaName)… (/ for commands, @ for personas)"
        case .queue:
            "Queue a follow-up for when \(personaName) finishes…"
        case .steer:
            "Steer \(personaName) mid-turn without discarding work…"
        case .aside:
            "Ask on the side. \(personaName) keeps working…"
        case .interrupt:
            "Stop \(personaName) and steer it…"
        }
    }

    /// Cycles through `runningModes` (Tab / Shift+Tab while a reply is running).
    public func cycled(backward: Bool = false) -> ChatSendMode {
        let modes = Self.runningModes
        guard let idx = modes.firstIndex(of: self) else {
            return backward ? modes[modes.count - 1] : modes[0]
        }
        let step = backward ? modes.count - 1 : 1
        return modes[(idx + step) % modes.count]
    }

    public static let runningModes: [ChatSendMode] = [.queue, .steer, .aside, .interrupt]
}

public enum ChatComposerSendLogic {
    public static func resolveSendMode(
        isRunning: Bool,
        preferredWhileRunning: ChatSendMode,
        parsedCommand: ChatParsedCommand?
    ) -> ChatSendMode {
        if let cmd = parsedCommand {
            switch cmd.name {
            case "steer": return isRunning ? .steer : .send
            case "queue": return isRunning ? .queue : .send
            case "aside": return .aside
            default: break
            }
        }
        guard isRunning else { return .send }
        return preferredWhileRunning == .send ? .queue : preferredWhileRunning
    }

    /// Queue, steer, and aside endpoints carry text only; interrupt and ordinary send accept attachments, context chips, and research mode.
    public static func textOnlyValidationError(
        mode: ChatSendMode,
        hasAttachments: Bool,
        hasContextChips: Bool,
        researchMode: Bool
    ) -> String? {
        guard mode == .queue || mode == .steer || mode == .aside else { return nil }
        guard hasAttachments || hasContextChips || researchMode else { return nil }
        let subject: String = switch mode {
        case .aside: "An aside"
        case .steer: "A steer"
        default: "A follow-up"
        }
        return "\(subject) is text only: remove the context and files, or pick Interrupt to send them now."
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
        if mode == .steer && !supportsSteer {
            return "Redirect"
        }
        return mode.label
    }

    public static func actionLabel(_ mode: ChatSendMode, supportsSteer: Bool) -> String {
        if mode == .steer && !supportsSteer {
            return "Interrupt & Steer"
        }
        return mode.actionLabel
    }

    public static func modeHint(_ mode: ChatSendMode, supportsSteer: Bool) -> String {
        if mode == .steer && !supportsSteer {
            return "This harness can\u{2019}t steer mid-turn; sending interrupts the current turn and redirects it"
        }
        return mode.hint
    }

    public static func placeholder(_ mode: ChatSendMode, personaName: String, supportsSteer: Bool) -> String {
        if mode == .steer && !supportsSteer {
            return "Interrupt \(personaName) and redirect this turn\u{2026}"
        }
        return mode.placeholder(personaName: personaName)
    }

    public static func attachmentHelpText(supportsVision: Bool) -> String {
        if supportsVision {
            return "Attach files or images"
        }
        return "Attach text/document files (image vision isn\u{2019}t supported on this offline harness)"
    }

    public static func liveDiffStatusText(isRunning: Bool, supportsSteer: Bool) -> String {
        guard isRunning else { return "Latest turn snapshot" }
        return supportsSteer
            ? "Streaming live changes — click any diff line to steer"
            : "Streaming live changes — click any diff line to interrupt & steer"
    }

    public static func diffLineSteerHelpText(path: String, line: Int, supportsSteer: Bool) -> String {
        supportsSteer
            ? "Queue mid-turn steer anchored at \(path):\(line)"
            : "Interrupt turn and redirect anchored at \(path):\(line) (in-flight steer unavailable on this harness)"
    }

    public static func offlineTierBadgeSummary(_ caps: API.HarnessCapabilities?) -> String? {
        guard let caps, caps.offlineTier else { return nil }
        var notes: [String] = []
        if !caps.vision { notes.append("no vision") }
        if !caps.subagents { notes.append("no subagents") }
        if !caps.steer { notes.append("interrupt-only steer") }
        if !caps.nativeSkills { notes.append("no native skills") }
        return notes.isEmpty ? "Offline tier" : "Offline tier (\(notes.joined(separator: ", ")))"
    }
}

public struct ChatDictationAnchor: Equatable, Sendable {
    public let prefix: String
    public let suffix: String

    public init(prefix: String, suffix: String) {
        self.prefix = prefix
        self.suffix = suffix
    }
}

public enum ChatComposerDictationLogic {
    /// Minimum press duration (seconds) that activates press-and-hold push-to-talk.
    public static let holdThresholdSeconds: TimeInterval = 0.28

    public enum ReleaseAction: Sendable, Equatable {
        case stopAndCommit
        case keepListening
    }

    /// Resolves mic button release between press-and-hold push-to-talk and tap-to-toggle.
    public static func releaseAction(
        elapsedSeconds: TimeInterval,
        wasListeningBeforePress: Bool
    ) -> ReleaseAction {
        if wasListeningBeforePress { return .stopAndCommit }
        return elapsedSeconds >= holdThresholdSeconds ? .stopAndCommit : .keepListening
    }

    /// Splits `text` at a UTF-16 cursor offset (clamped to valid bounds) into prefix and suffix.
    public static func anchor(in text: String, cursorUTF16: Int) -> ChatDictationAnchor {
        let ns = text as NSString
        let clamped = max(0, min(cursorUTF16, ns.length))
        return ChatDictationAnchor(
            prefix: ns.substring(to: clamped),
            suffix: ns.substring(from: clamped)
        )
    }

    /// Composes `anchor` with `spoken` text, adding separating spaces only when adjacent text
    /// doesn't already have whitespace, and returns the updated text plus the UTF-16 cursor
    /// offset immediately after `spoken`.
    public static func compose(anchor: ChatDictationAnchor, spoken: String) -> (text: String, cursorUTF16: Int) {
        let trimmed = spoken.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            return (anchor.prefix + anchor.suffix, (anchor.prefix as NSString).length)
        }
        let needsLeadingSpace = anchor.prefix.last.map { !$0.isWhitespace } ?? false
        let needsTrailingSpace = anchor.suffix.first.map { !$0.isWhitespace } ?? false
        let leading = needsLeadingSpace ? " " : ""
        let trailing = needsTrailingSpace ? " " : ""
        let combined = anchor.prefix + leading + trimmed + trailing + anchor.suffix
        let cursor = (anchor.prefix as NSString).length + ((leading + trimmed) as NSString).length
        return (combined, cursor)
    }
}

public enum ChatHarnessUsageLogic {
    public static func compactBadge(for activity: API.HarnessActivity) -> String {
        if !activity.connected { return "Offline" }
        if activity.limitedUntil != nil { return "Limited" }
        if activity.usageChecking && activity.windows.isEmpty { return "Checking…" }
        if let primary = activity.windows.first {
            return "\(Int(primary.usedPercent.rounded()))%"
        }
        return activity.running > 0 ? "\(activity.running) active" : "Ready"
    }

    public static func railUsageRows(for activity: API.HarnessActivity, now: Date = Date()) -> [RailUsage] {
        guard activity.usageAvailable else {
            return [
                RailUsage(
                    id: "\(activity.harness):unavailable",
                    title: activity.label,
                    value: activity.connected ? "Connected" : "Offline",
                    unavailable: true,
                    sub: activity.usageChecking ? "Checking plan allowance…" : "Plan allowance not reported for this harness."
                ),
            ]
        }

        if activity.windows.isEmpty {
            return [
                RailUsage(
                    id: "\(activity.harness):empty",
                    title: activity.label,
                    value: activity.limitedUntil != nil ? "Limited" : "Ready",
                    tone: activity.limitedUntil != nil ? .limited : .normal,
                    unavailable: true,
                    sub: activity.limitedUntil.map { "Limited until \(resetLabel($0, now: now))" }
                ),
            ]
        }

        return activity.windows.map { window in
            let clamped = min(max(window.usedPercent, 0), 100)
            let tone: UsageTone = (activity.limitedUntil != nil || clamped >= 100)
                ? .limited
                : (clamped >= 80 ? .warn : .normal)
            var meta: [String] = []
            if let plan = activity.plan, !plan.isEmpty {
                meta.append(plan.capitalized)
            }
            if let resetsAt = window.resetsAt {
                meta.append("Resets \(resetLabel(resetsAt, now: now))")
            }
            return RailUsage(
                id: "\(activity.harness):\(window.id)",
                title: window.label,
                value: "\(Int(clamped.rounded()))%",
                fraction: clamped / 100.0,
                tone: tone,
                meta: meta.isEmpty ? nil : meta
            )
        }
    }

    private static func resetLabel(_ iso: String, now: Date) -> String {
        guard let date = APIDate.parse(iso) else { return iso }
        let seconds = max(0, Int(date.timeIntervalSince(now)))
        if seconds < 60 { return "soon" }
        let minutes = seconds / 60
        if minutes < 60 { return "in \(minutes)m" }
        let hours = minutes / 60
        if hours < 24 {
            let rem = minutes % 60
            return rem > 0 ? "in \(hours)h \(rem)m" : "in \(hours)h"
        }
        return "in \(hours / 24)d"
    }
}

// MARK: - Multi-Persona Roundtable (`/roundtable`)

public enum ChatRoundtableResolution: Sendable, Equatable {
    case prompt(String)
    case error(String)
}

public enum ChatRoundtableLogic {
    /// Builds a structured multi-persona roundtable prompt from `/roundtable [@A @B] <topic>`.
    /// Mentions each participating persona so server routing queues them sequentially, and
    /// includes an explicit relay cap phrase matching the participant count.
    public static func buildPrompt(
        raw: String,
        allPersonaNames: [String],
        participantNames: [String]
    ) -> ChatRoundtableResolution {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            return .error("Usage: /roundtable [@PersonaA @PersonaB] <topic>")
        }

        // Match longest names first so "@Tech Lead" beats "@Tech".
        let sortedKnown = Array(Set(allPersonaNames.map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }))
            .sorted { $0.count > $1.count }

        var mentioned: [String] = []
        var remainder = trimmed
        let loweredAll = sortedKnown.map { ($0, $0.lowercased()) }
        var scanIdx = remainder.startIndex
        var rangesToStrip: [Range<String.Index>] = []

        while scanIdx < remainder.endIndex {
            if remainder[scanIdx] == "@" {
                let prevIsWord: Bool = {
                    guard scanIdx > remainder.startIndex else { return false }
                    let prev = remainder[remainder.index(before: scanIdx)]
                    return prev.isLetter || prev.isNumber || prev == "_"
                }()
                if !prevIsWord {
                    let afterAt = remainder.index(after: scanIdx)
                    let tail = remainder[afterAt...]
                    if let hit = loweredAll.first(where: { orig, low in
                        guard tail.count >= orig.count else { return false }
                        let end = remainder.index(afterAt, offsetBy: orig.count)
                        guard remainder[afterAt..<end].lowercased() == low else { return false }
                        if end < remainder.endIndex {
                            let next = remainder[end]
                            if next.isLetter || next.isNumber || next == "_" { return false }
                        }
                        return true
                    }) {
                        let end = remainder.index(afterAt, offsetBy: hit.0.count)
                        if !mentioned.contains(where: { $0.caseInsensitiveCompare(hit.0) == .orderedSame }) {
                            mentioned.append(hit.0)
                        }
                        rangesToStrip.append(scanIdx..<end)
                        scanIdx = end
                        continue
                    }
                }
            }
            scanIdx = remainder.index(after: scanIdx)
        }

        for r in rangesToStrip.reversed() {
            remainder.replaceSubrange(r, with: "")
        }
        let topic = remainder
            .trimmingCharacters(in: CharacterSet.whitespacesAndNewlines.union(CharacterSet(charactersIn: ":-–—")))
            .trimmingCharacters(in: .whitespacesAndNewlines)

        let targets: [String]
        if mentioned.count >= 2 {
            targets = mentioned
        } else if !mentioned.isEmpty {
            // Combine explicitly mentioned persona with existing chat participants.
            var combined = mentioned
            for p in participantNames {
                let clean = p.trimmingCharacters(in: .whitespacesAndNewlines)
                if !clean.isEmpty && !combined.contains(where: { $0.caseInsensitiveCompare(clean) == .orderedSame }) {
                    combined.append(clean)
                }
            }
            targets = combined
        } else if participantNames.count >= 2 {
            targets = participantNames
        } else {
            return .error("Add at least 2 personas to this chat or mention them (e.g. /roundtable @Judy @Iris <topic>).")
        }

        return buildPrompt(selectedNames: targets, topic: topic)
    }

    public static func buildPrompt(selectedNames: [String], topic: String) -> ChatRoundtableResolution {
        var unique: [String] = []
        for rawName in selectedNames {
            let clean = rawName.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !clean.isEmpty else { continue }
            if !unique.contains(where: { $0.caseInsensitiveCompare(clean) == .orderedSame }) {
                unique.append(clean)
            }
        }
        guard unique.count >= 2 else {
            return .error("Pick at least 2 personas for a roundtable.")
        }
        let cleanTopic = topic.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleanTopic.isEmpty else {
            return .error("Provide a topic or question for the roundtable.")
        }
        let mentions = unique.map { "@\($0)" }.joined(separator: " ")
        let replies = max(2, unique.count)
        let prompt = "\(mentions) — Roundtable (keep it to \(replies) replies): each persona give one concise, distinct take on this without repeating earlier points.\n\n\(cleanTopic)"
        return .prompt(prompt)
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
        switch effort.rawValue.lowercased() {
        case "low": "Low"
        case "medium": "Medium"
        case "high": "High"
        case "xhigh": "Extra high"
        case "max": "Max"
        default: effort.rawValue.capitalized
        }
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
    public enum ControlGroup: Sendable, Equatable {
        case leadingTool
        case leadingPicker
        case trailingPicker
        case usage
        case runningMode
        case trailingAction
    }

    public struct Item: Sendable, Equatable {
        public let group: ControlGroup
        public let width: Double
        public let height: Double

        public init(group: ControlGroup, width: Double, height: Double) {
            self.group = group
            self.width = max(0, width)
            self.height = max(0, height)
        }
    }

    public struct Frame: Sendable, Equatable {
        public let x: Double
        public let y: Double
        public let width: Double
        public let height: Double

        public init(x: Double, y: Double, width: Double, height: Double) {
            self.x = x
            self.y = y
            self.width = width
            self.height = height
        }

        public var maxX: Double { x + width }
        public var maxY: Double { y + height }
    }

    public struct Result: Sendable, Equatable {
        public let width: Double
        public let height: Double
        public let frames: [Frame]
        public let isCompact: Bool

        public init(width: Double, height: Double, frames: [Frame], isCompact: Bool) {
            self.width = width
            self.height = height
            self.frames = frames
            self.isCompact = isCompact
        }
    }

    public static func layout(
        items: [Item],
        availableWidth: Double?,
        spacing: Double = 6,
        rowSpacing: Double = 6,
        minGap: Double = 8
    ) -> Result {
        guard !items.isEmpty else {
            return Result(width: availableWidth.flatMap { $0.isFinite ? max(0, $0) : nil } ?? 0, height: 0, frames: [], isCompact: false)
        }

        if let availableWidth, availableWidth.isFinite, availableWidth <= 0 {
            let zeroFrames = items.map { Frame(x: 0, y: 0, width: 0, height: $0.height) }
            let h = items.map(\.height).max() ?? 0
            return Result(width: 0, height: h, frames: zeroFrames, isCompact: true)
        }

        let finiteWidth: Double? = availableWidth.flatMap { ($0.isFinite && $0 > 0) ? $0 : nil }

        let wideLeft = items.indices.filter { items[$0].group == .leadingTool || items[$0].group == .leadingPicker }
        let wideRight = items.indices.filter {
            items[$0].group == .trailingPicker || items[$0].group == .usage || items[$0].group == .runningMode || items[$0].group == .trailingAction
        }

        let leftWidth = rowNaturalWidth(wideLeft, items: items, spacing: spacing)
        let rightWidth = rowNaturalWidth(wideRight, items: items, spacing: spacing)
        let middleGap = (!wideLeft.isEmpty && !wideRight.isEmpty) ? minGap : 0
        let singleRowMinWidth = leftWidth + middleGap + rightWidth

        if finiteWidth == nil || singleRowMinWidth <= (finiteWidth ?? 0) + 0.5 {
            let totalWidth = finiteWidth ?? singleRowMinWidth
            let rowHeight = items.map(\.height).max() ?? 0
            var frames = Array(repeating: Frame(x: 0, y: 0, width: 0, height: 0), count: items.count)

            var x = 0.0
            for idx in wideLeft {
                let item = items[idx]
                frames[idx] = Frame(x: x, y: (rowHeight - item.height) / 2, width: item.width, height: item.height)
                x += item.width + spacing
            }

            var rx = max(x, totalWidth - rightWidth)
            for idx in wideRight {
                let item = items[idx]
                frames[idx] = Frame(x: rx, y: (rowHeight - item.height) / 2, width: item.width, height: item.height)
                rx += item.width + spacing
            }

            return Result(width: totalWidth, height: rowHeight, frames: frames, isCompact: false)
        }

        // Compact multi-row arrangement strictly within `maxWidth`.
        let maxWidth = finiteWidth!
        let leadingTools = items.indices.filter { items[$0].group == .leadingTool }
        let leadingPickers = items.indices.filter { items[$0].group == .leadingPicker }
        let trailingPickers = items.indices.filter { items[$0].group == .trailingPicker }
        let usageItems = items.indices.filter { items[$0].group == .usage }
        let runningModes = items.indices.filter { items[$0].group == .runningMode }
        let trailingActions = items.indices.filter { items[$0].group == .trailingAction }

        let toolsWidth = rowNaturalWidth(leadingTools, items: items, spacing: spacing)
        let actionsWithUsage = usageItems + trailingActions
        let actionsWithUsageWidth = rowNaturalWidth(actionsWithUsage, items: items, spacing: spacing)
        let actionsOnlyWidth = rowNaturalWidth(trailingActions, items: items, spacing: spacing)

        let gapForBottomWithUsage = (!leadingTools.isEmpty && !actionsWithUsage.isEmpty) ? minGap : 0
        let usageFitsOnBottomRow = !usageItems.isEmpty
            && (toolsWidth + gapForBottomWithUsage + actionsWithUsageWidth <= maxWidth + 0.5)

        let upperIndices: [Int] = leadingPickers
            + trailingPickers
            + (usageFitsOnBottomRow ? [] : usageItems)
            + runningModes
        let bottomTrailing = usageFitsOnBottomRow ? actionsWithUsage : trailingActions
        let bottomTrailingWidth = usageFitsOnBottomRow ? actionsWithUsageWidth : actionsOnlyWidth

        var frames = Array(repeating: Frame(x: 0, y: 0, width: 0, height: 0), count: items.count)
        var y = 0.0

        // Upper flow rows (pickers, optional usage, optional running mode switcher).
        y = placeFlowRows(
            indices: upperIndices,
            items: items,
            maxWidth: maxWidth,
            startY: y,
            spacing: spacing,
            rowSpacing: rowSpacing,
            trailingAlign: false,
            frames: &frames
        )

        // Bottom action row(s): leading tools on left, primary actions right-aligned.
        let hasUpper = !upperIndices.isEmpty
        let hasBottom = !leadingTools.isEmpty || !bottomTrailing.isEmpty
        if hasBottom {
            if hasUpper { y += rowSpacing }
            let bottomGap = (!leadingTools.isEmpty && !bottomTrailing.isEmpty) ? minGap : 0
            if toolsWidth + bottomGap + bottomTrailingWidth <= maxWidth + 0.5 {
                let rowHeight = (leadingTools + bottomTrailing).map { items[$0].height }.max() ?? 0
                var x = 0.0
                for idx in leadingTools {
                    let item = items[idx]
                    let w = min(item.width, maxWidth)
                    frames[idx] = Frame(x: x, y: y + (rowHeight - item.height) / 2, width: w, height: item.height)
                    x += w + spacing
                }
                var rx = max(x, maxWidth - bottomTrailingWidth)
                for idx in bottomTrailing {
                    let item = items[idx]
                    let w = min(item.width, maxWidth)
                    frames[idx] = Frame(x: rx, y: y + (rowHeight - item.height) / 2, width: w, height: item.height)
                    rx += w + spacing
                }
                y += rowHeight
            } else {
                // Ultra-narrow fallback: wrap leading tools above right-aligned trailing actions.
                if !leadingTools.isEmpty {
                    y = placeFlowRows(
                        indices: leadingTools,
                        items: items,
                        maxWidth: maxWidth,
                        startY: y,
                        spacing: spacing,
                        rowSpacing: rowSpacing,
                        trailingAlign: false,
                        frames: &frames
                    )
                    if !bottomTrailing.isEmpty { y += rowSpacing }
                }
                if !bottomTrailing.isEmpty {
                    y = placeFlowRows(
                        indices: bottomTrailing,
                        items: items,
                        maxWidth: maxWidth,
                        startY: y,
                        spacing: spacing,
                        rowSpacing: rowSpacing,
                        trailingAlign: true,
                        frames: &frames
                    )
                }
            }
        }

        return Result(width: maxWidth, height: y, frames: frames, isCompact: true)
    }

    private static func rowNaturalWidth(_ indices: [Int], items: [Item], spacing: Double) -> Double {
        guard !indices.isEmpty else { return 0 }
        let sum = indices.reduce(0.0) { $0 + items[$1].width }
        return sum + spacing * Double(indices.count - 1)
    }

    private static func placeFlowRows(
        indices: [Int],
        items: [Item],
        maxWidth: Double,
        startY: Double,
        spacing: Double,
        rowSpacing: Double,
        trailingAlign: Bool,
        frames: inout [Frame]
    ) -> Double {
        guard !indices.isEmpty else { return startY }
        var rows: [[Int]] = []
        var currentRow: [Int] = []
        var currentWidth = 0.0

        for idx in indices {
            let w = min(items[idx].width, maxWidth)
            let needed = currentRow.isEmpty ? w : currentWidth + spacing + w
            if !currentRow.isEmpty && needed > maxWidth + 0.5 {
                rows.append(currentRow)
                currentRow = [idx]
                currentWidth = w
            } else {
                currentRow.append(idx)
                currentWidth = needed
            }
        }
        if !currentRow.isEmpty {
            rows.append(currentRow)
        }

        var y = startY
        for (rowOffset, row) in rows.enumerated() {
            if rowOffset > 0 { y += rowSpacing }
            let rowHeight = row.map { items[$0].height }.max() ?? 0
            let widths = row.map { min(items[$0].width, maxWidth) }
            let usedWidth = widths.reduce(0.0, +) + spacing * Double(max(0, row.count - 1))
            var x = trailingAlign ? max(0, maxWidth - usedWidth) : 0.0
            for (i, idx) in row.enumerated() {
                let w = widths[i]
                let h = items[idx].height
                frames[idx] = Frame(x: x, y: y + (rowHeight - h) / 2, width: w, height: h)
                x += w + spacing
            }
            y += rowHeight
        }
        return y
    }
}
