import Foundation

/// Chat list and message actions for the iOS companion: pins, rename, edit, fork, asides,
/// participants, and offline sends. Mirrors what the desktop chat screen allows.
public enum CompanionChatActionsLogic {
    // MARK: Pins

    /// Pins are local to the device, as on the desktop (`ChatScreenModel.pinnedIds`).
    public static let pinnedDefaultsKey = "companion.chat.pinnedIds"

    public static func decodePins(_ raw: String) -> Set<String> {
        Set(raw.split(separator: ",").map(String.init).filter { !$0.isEmpty })
    }

    public static func encodePins(_ pins: Set<String>) -> String {
        pins.sorted().joined(separator: ",")
    }

    /// Splits `chats` into pinned and the rest, each keeping the server's order.
    public static func partitionPinned(_ chats: [API.ChatSession], pins: Set<String>) -> (pinned: [API.ChatSession], others: [API.ChatSession]) {
        guard !pins.isEmpty else { return ([], chats) }
        var pinned: [API.ChatSession] = []
        var others: [API.ChatSession] = []
        for chat in chats {
            if pins.contains(chat.id) { pinned.append(chat) } else { others.append(chat) }
        }
        return (pinned, others)
    }

    // MARK: Rename

    /// The title to save, or nil when the draft is blank or unchanged.
    public static func renamedTitle(draft: String, current: String) -> String? {
        let trimmed = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, trimmed != current else { return nil }
        return trimmed
    }

    // MARK: Edit and fork

    /// The one message that can be edited: the last user message, while no turn runs and the chat
    /// isn't archived (the server's `editLastChatMessage` rewrites only the latest turn).
    public static func editableMessageId(messages: [API.ChatMessage], isRunning: Bool, archived: Bool) -> String? {
        guard !isRunning, !archived else { return nil }
        return messages.last(where: { $0.role == .user })?.id
    }

    /// The edited body to send, or nil when it's blank or unchanged.
    public static func editedBody(draft: String, original: String) -> String? {
        let trimmed = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, trimmed != original.trimmingCharacters(in: .whitespacesAndNewlines) else { return nil }
        return trimmed
    }

    /// Messages after an edit: everything before the edited turn, then the edited message.
    public static func messagesAfterEdit(_ messages: [API.ChatMessage], edited: API.ChatMessage) -> [API.ChatMessage] {
        messages.filter { $0.seq < edited.seq } + [edited]
    }

    /// Messages after a send: the posted message appended unless the list already has it.
    public static func messagesAfterSend(_ messages: [API.ChatMessage], posted: API.ChatMessage) -> [API.ChatMessage] {
        messages.contains(where: { $0.id == posted.id }) ? messages : messages + [posted]
    }

    public static func forkDefaultTitle(chatTitle: String) -> String {
        let trimmed = chatTitle.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? "Forked chat" : "Fork of \(trimmed)"
    }

    /// Whether the fork sheet offers to branch the repository, and its default.
    public static func forkBranchOption(session: API.ChatSession?, message: API.ChatMessage) -> (offered: Bool, defaultOn: Bool) {
        let hasRepo = !(session?.repoUrl ?? "").isEmpty
        return (hasRepo, hasRepo && (message.gitCommitSha != nil || message.gitBranch != nil))
    }

    public static func forkRequest(message: API.ChatMessage, title: String, branchOffered: Bool, branchRepo: Bool, branchName: String) -> API.ForkChatRequest {
        let trimmedTitle = title.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedBranch = branchName.trimmingCharacters(in: .whitespacesAndNewlines)
        return API.ForkChatRequest(
            branchName: branchOffered && branchRepo && !trimmedBranch.isEmpty ? trimmedBranch : nil,
            branchRepo: branchOffered ? branchRepo : nil,
            messageId: message.id,
            title: trimmedTitle.isEmpty ? nil : trimmedTitle
        )
    }

    // MARK: Asides

    /// The thread anchored on a message: its newest aside that isn't a second opinion
    /// (desktop `ChatThreadInspectorView`).
    public static func thread(for messageId: String, asides: [API.ChatSession]) -> API.ChatSession? {
        asides.last(where: { $0.anchorMessageId == messageId && $0.secondOpinion != true })
    }

    /// Message ids that have a thread, so the transcript can show a reply chip under them.
    public static func threadedMessageIds(_ asides: [API.ChatSession]) -> Set<String> {
        Set(asides.compactMap { $0.secondOpinion == true ? nil : $0.anchorMessageId })
    }

    // MARK: Participants and speaker

    public static func participants(_ session: API.ChatSession?) -> [API.PersonaSummary] {
        if let list = session?.participants, !list.isEmpty { return list }
        return session?.persona.map { [$0] } ?? []
    }

    /// Who answers the next message: the chosen speaker, else the host persona.
    public static func nextSpeaker(_ session: API.ChatSession?) -> API.PersonaSummary? {
        session?.speaker ?? session?.persona
    }

    public static func speakerName(_ session: API.ChatSession?) -> String {
        nextSpeaker(session)?.name ?? session?.agent.name ?? "Persona"
    }

    /// Personas that can still be added to the chat.
    public static func addablePersonas(_ personas: [API.Persona], session: API.ChatSession?) -> [API.Persona] {
        let existing = Set(participants(session).map(\.id))
        return personas.filter { !existing.contains($0.id) }
    }

    /// `@mention` suggestions for the draft's trailing `@query`, participants first.
    public static func mentionSuggestions(
        draft: String,
        cursorUTF16: Int? = nil,
        personas: [API.Persona],
        session: API.ChatSession?,
        limit: Int = 6
    ) -> (trigger: ChatMentionTrigger, candidates: [ChatMentionCandidate])? {
        guard !personas.isEmpty,
              let trigger = ChatMentionLogic.detectTrigger(in: draft, cursorUTF16: cursorUTF16 ?? draft.utf16.count)
        else { return nil }
        let participantIds = Set(participants(session).map(\.id))
        let ranked = ChatMentionLogic.rankCandidates(
            personas.map(ChatMentionCandidate.init),
            query: trigger.query,
            participantIds: participantIds
        )
        guard !ranked.isEmpty else { return nil }
        return (trigger, Array(ranked.prefix(limit)))
    }

    // MARK: Offline sends

    /// Whether a failed or impossible send should wait in the offline queue: plain text only, not
    /// mid-turn (a steer or queued follow-up is about the turn running now), and only when the Mac
    /// can't be reached. A rejected message is an error to show, not to retry.
    public static func shouldQueueOffline(hasClient: Bool, error: APIError?, hasAttachments: Bool, midTurn: Bool) -> Bool {
        guard !hasAttachments, !midTurn else { return false }
        if !hasClient { return true }
        switch error {
        case .unreachable?, .timeout?: return true
        default: return false
        }
    }

    /// The drafts waiting in the offline queue for `chatId`, oldest first.
    public static func queuedDrafts(_ items: [OfflineQueuedAction], chatId: String) -> [(id: UUID, body: String)] {
        items.compactMap { item in
            if case .chatDraft(let id, let draftChatId, let body, _) = item, draftChatId == chatId {
                return (id, body)
            }
            return nil
        }
    }

    // MARK: Model and effort

    /// The message fields for the composer's model choice: nil fields keep the chat's own.
    public static func modelOverrides(
        selectedHarness: API.Harness?,
        selectedModel: String?,
        selectedEffort: API.ChatEffort?
    ) -> (harness: API.Harness?, model: String?, effort: API.NewChatMessage.Effort?) {
        (selectedHarness, selectedModel, selectedEffort.map { API.NewChatMessage.Effort(rawValue: $0.rawValue) })
    }
}
