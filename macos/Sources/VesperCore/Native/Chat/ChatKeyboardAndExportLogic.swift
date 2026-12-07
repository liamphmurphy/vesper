import Foundation
import VesperClient

// MARK: - Keyboard-First Transcript Navigation

public enum ChatKeyboardAction: Equatable, Sendable {
    case jumpPreviousTurn
    case jumpNextTurn
    case copyLastReply
    case toggleOutline
    case openContextCompact
    case toggleLiveVoice

    fileprivate init(_ rust: CcChatKeyboardAction) {
        switch rust {
        case .jumpPreviousTurn: self = .jumpPreviousTurn
        case .jumpNextTurn: self = .jumpNextTurn
        case .copyLastReply: self = .copyLastReply
        case .toggleOutline: self = .toggleOutline
        case .openContextCompact: self = .openContextCompact
        case .toggleLiveVoice: self = .toggleLiveVoice
        }
    }
}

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
        ).map(ChatKeyboardAction.init)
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
