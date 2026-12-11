import Foundation
import VesperClient

// MARK: - Keyboard-First Transcript Navigation

public typealias ChatKeyboardAction = CcChatKeyboardAction

public enum ChatKeyboardNavLogic {
    /// macOS virtual key codes for arrow keys.
    public static let upArrowKeyCode: UInt16 = 126
    public static let downArrowKeyCode: UInt16 = 125

    /// Maps a key event into a chat shortcut action when modifiers match exactly.
    public static func resolveAction(
        keyCode: UInt16,
        charactersIgnoringModifiers: String?,
        command: Bool,
        shift: Bool,
        option: Bool,
        control: Bool
    ) -> ChatKeyboardAction? {
        ccChatKeyboardResolveAction(
            keyCode: keyCode,
            charactersIgnoringModifiers: charactersIgnoringModifiers,
            command: command,
            shift: shift,
            option: option,
            control: control
        )
    }

    /// Computes the next or previous conversational turn message ID (`direction` < 0 = older, > 0 = newer).
    public static func stepTurnMessageId(
        messages: [API.ChatMessage],
        currentId: String?,
        direction: Int
    ) -> String? {
        ccChatKeyboardStepTurnId(
            messages: messages.map(rustNavInput),
            currentId: currentId,
            direction: Int64(direction)
        )
    }

    /// Returns the markdown body of the most recent assistant reply in `messages`, if any.
    public static func lastAssistantReplyBody(in messages: [API.ChatMessage]) -> String? {
        ccChatKeyboardLastAssistantReplyBody(messages: messages.map(rustNavInput))
    }

    private static func rustNavInput(_ msg: API.ChatMessage) -> CcChatTurnNavMessageInput {
        let role: CcChatMessageRole = switch msg.role {
        case .user: .user
        case .assistant: .assistant
        default: .system
        }
        return CcChatTurnNavMessageInput(id: msg.id, role: role, bodyMd: msg.bodyMd)
    }
}

// MARK: - Full-Chat Export (Markdown, PDF via PrintDocument, Knowledge)

public enum ChatExportLogic {
    /// Builds a clean, portable Markdown export of a full chat transcript, optionally including
    /// folded tool traces per assistant turn.
    public static func exportMarkdown(
        session: API.ChatSession,
        messages: [API.ChatMessage],
        eventsByRunId: [String: [API.RunEvent]] = [:],
        includeToolTraces: Bool = false
    ) -> String {
        ccChatExportMarkdown(doc: buildDocumentInput(
            session: session,
            messages: messages,
            eventsByRunId: eventsByRunId,
            includeToolTraces: includeToolTraces
        ))
    }

    /// Builds a `PrintDocument` for PDF export via `PrintRenderer`.
    public static func printDocument(
        session: API.ChatSession,
        messages: [API.ChatMessage],
        eventsByRunId: [String: [API.RunEvent]] = [:],
        includeToolTraces: Bool = false
    ) -> PrintDocument {
        let doc = buildDocumentInput(
            session: session,
            messages: messages,
            eventsByRunId: eventsByRunId,
            includeToolTraces: includeToolTraces
        )
        let parts = ccChatExportPrintParts(doc: doc)
        let header = PrintHeader(
            folder: session.space?.name,
            title: doc.title,
            metaLine: parts.metaLine
        )
        return PrintDocument(
            title: doc.title,
            style: .clean,
            header: header,
            body: [.markdown(MarkdownParser.parse(parts.bodyMd))]
        )
    }

    /// Generates a safe default filename (e.g. `my-chat-title.md` or `.pdf`).
    public static func defaultFileName(title: String, ext: String) -> String {
        ccChatExportDefaultFilename(title: title, ext: ext)
    }

    /// Prompt sent to the persona for "Summarize & Save to Knowledge".
    public static func summarizeToKnowledgePrompt(chatTitle: String) -> String {
        ccChatExportSummarizeToKnowledgePrompt(chatTitle: chatTitle)
    }

    // MARK: Debug transcript (thoughts, tool calls, timing)

    /// Every message and every run event behind them, in time order, for experiments and bug
    /// reports. `events` pairs each event with the run it came from; `incompleteRunIds` lists runs
    /// whose events failed to load so the export says it's partial.
    public static func debugMarkdown(
        session: API.ChatSession,
        messages: [API.ChatMessage],
        events: [(runId: String, event: API.RunEvent)],
        incompleteRunIds: [String] = [],
        exportedAt: Date = Date()
    ) -> String {
        let personaName = session.persona?.name ?? session.agent.name
        let rustMessages = messages.map { msg -> CcChatDebugMessageInput in
            let role: CcChatMessageRole = switch msg.role {
            case .user: .user
            case .assistant: .assistant
            default: .system
            }
            let speaker: String = switch msg.role {
            case .user: msg.author?.name ?? "You"
            case .assistant: msg.persona?.name ?? personaName
            default: "System"
            }
            return CcChatDebugMessageInput(
                seq: Int64(msg.seq),
                role: role,
                speaker: speaker,
                createdAt: msg.createdAt,
                bodyMd: msg.bodyMd,
                harness: msg.harness?.rawValue,
                model: msg.model,
                effort: msg.effort?.rawValue,
                runId: msg.runId,
                turnSeq: msg.turnSeq.map(Int64.init),
                inputTokens: msg.inputTokens.map(Int64.init),
                outputTokens: msg.outputTokens.map(Int64.init),
                cachedInputTokens: msg.cachedInputTokens.map(Int64.init),
                costUsd: msg.costUsd,
                attachmentFilenames: (msg.attachments ?? []).map(\.filename)
            )
        }
        let rustEvents = events.map { pair in
            CcChatDebugEventInput(
                runId: pair.runId,
                seq: Int64(pair.event.seq),
                eventType: pair.event.type.rawValue,
                at: pair.event.at,
                payloadJson: encodePayload(pair.event.payload)
            )
        }
        return ccChatExportDebugMarkdown(doc: CcChatDebugExportInput(
            title: ChatNav.chatTitle(session.title),
            chatId: session.id,
            personaName: personaName,
            spaceName: session.space?.name,
            harness: session.harness.rawValue,
            model: session.model,
            exportedAt: ISO8601DateFormatter().string(from: exportedAt),
            messages: rustMessages,
            events: rustEvents,
            incompleteRunIds: incompleteRunIds
        ))
    }

    /// The chat's whole history, oldest first. The chat screen only holds the newest page, so an
    /// export pages back with `before` until the server says there's nothing older.
    public static func loadAllMessages(chatId: String, client: APIClient) async throws -> [API.ChatMessage] {
        var pages: [[API.ChatMessage]] = []
        var before: Int? = nil
        while true {
            try Task.checkCancellation()
            let page = try await client.send(API.listChatMessages(id: chatId, before: before, limit: 1000), timeout: 60)
            guard let oldest = page.messages.first else { break }
            pages.append(page.messages)
            if !page.hasMore || (before.map { oldest.seq >= $0 } ?? false) { break }
            before = oldest.seq
        }
        return pages.reversed().flatMap { $0 }
    }

    /// Every event of a run, in seq order. Without a cursor the server returns only the newest
    /// window, so this walks forward with `after` until a page comes back short.
    public static func loadAllRunEvents(runId: String, client: APIClient) async throws -> [API.RunEvent] {
        let pageSize = 1000
        var events: [API.RunEvent] = []
        var after = 0
        while true {
            try Task.checkCancellation()
            let page = try await client.send(API.listRunEvents(id: runId, after: after), timeout: 60).events
            events.append(contentsOf: page)
            guard page.count >= pageSize, let last = page.last, last.seq > after else { break }
            after = last.seq
        }
        return events
    }

    private static func encodePayload(_ payload: [String: JSONValue]) -> String {
        guard let data = try? JSONEncoder().encode(payload),
              let str = String(data: data, encoding: .utf8) else { return "{}" }
        return str
    }

    private static func buildDocumentInput(
        session: API.ChatSession,
        messages: [API.ChatMessage],
        eventsByRunId: [String: [API.RunEvent]],
        includeToolTraces: Bool
    ) -> CcChatExportDocumentInput {
        let title = ChatNav.chatTitle(session.title)
        let personaName = session.persona?.name ?? session.agent.name
        let turnWindows = ChatTurnActivity.turnWindows(for: messages)

        let rustMessages = messages.map { msg -> CcChatExportMessageInput in
            let speaker: String = switch msg.role {
            case .user: "You"
            case .assistant: msg.persona?.name ?? personaName
            default: "System"
            }
            var steps: [CcChatExportStepInput] = []
            if includeToolTraces,
               msg.role == .assistant,
               let runId = msg.runId,
               let rawEvents = eventsByRunId[runId],
               !rawEvents.isEmpty {
                let win = turnWindows[msg.id]
                let activity = ChatTurnActivity.fold(
                    events: rawEvents.map(ChatRunEvent.init),
                    since: win?.since,
                    until: win?.until
                )
                steps = activity.steps.map {
                    CcChatExportStepInput(title: $0.title, isFailed: $0.state == .failed)
                }
            }
            return CcChatExportMessageInput(
                speaker: speaker,
                isAssistant: msg.role == .assistant,
                model: msg.model,
                bodyMd: msg.bodyMd,
                attachmentFilenames: (msg.attachments ?? []).map(\.filename),
                toolSteps: steps
            )
        }

        return CcChatExportDocumentInput(
            title: title,
            personaName: personaName,
            spaceName: session.space?.name,
            model: session.model,
            messages: rustMessages
        )
    }
}
