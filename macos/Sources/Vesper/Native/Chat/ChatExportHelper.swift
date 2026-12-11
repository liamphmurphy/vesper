import AppKit
import UniformTypeIdentifiers
import VesperCore

@MainActor
enum ChatExportHelper {
    /// Writes a chat transcript as clean Markdown (with optional tool traces) via NSSavePanel.
    static func exportMarkdown(
        session: API.ChatSession,
        messages: [API.ChatMessage],
        eventsByRunId: [String: [API.RunEvent]],
        includeToolTraces: Bool
    ) throws -> URL? {
        let md = ChatExportLogic.exportMarkdown(
            session: session,
            messages: messages,
            eventsByRunId: eventsByRunId,
            includeToolTraces: includeToolTraces
        )
        let defaultName = ChatExportLogic.defaultFileName(title: ChatNav.chatTitle(session.title), ext: "md")
        return try SettingsFilePanels.saveText(
            md,
            defaultName: defaultName,
            contentType: .plainText,
            title: includeToolTraces ? "Export Chat Markdown (with Tool Traces)" : "Export Chat Markdown"
        )
    }

    /// Loads the chat's entire history from the server (not just the page on screen) and saves it as
    /// Markdown: the plain transcript, or with `includeDebugTrace` every thought, tool call, tool
    /// result and timing from the runs behind it. Returns nil when the person cancels the panel.
    static func exportFullTranscript(
        session: API.ChatSession,
        client: APIClient,
        includeDebugTrace: Bool
    ) async throws -> URL? {
        let messages = try await ChatExportLogic.loadAllMessages(chatId: session.id, client: client)
        let title = ChatNav.chatTitle(session.title)
        guard includeDebugTrace else {
            let md = ChatExportLogic.exportMarkdown(session: session, messages: messages)
            return try SettingsFilePanels.saveText(
                md,
                defaultName: ChatExportLogic.defaultFileName(title: title, ext: "md"),
                contentType: .plainText,
                title: "Export Chat Transcript"
            )
        }

        var runIds: [String] = []
        for runId in messages.compactMap(\.runId) + [session.currentRunId].compactMap({ $0 })
        where !runId.isEmpty && !runIds.contains(runId) {
            runIds.append(runId)
        }
        var events: [(runId: String, event: API.RunEvent)] = []
        var incomplete: [String] = []
        for runId in runIds {
            do {
                let runEvents = try await ChatExportLogic.loadAllRunEvents(runId: runId, client: client)
                events.append(contentsOf: runEvents.map { (runId: runId, event: $0) })
            } catch is CancellationError {
                throw CancellationError()
            } catch {
                // One unreadable run shouldn't sink the export; the file flags it as incomplete.
                vlog("chat export: events for run \(runId) failed: \(error)")
                incomplete.append(runId)
            }
        }
        let md = ChatExportLogic.debugMarkdown(
            session: session,
            messages: messages,
            events: events,
            incompleteRunIds: incomplete
        )
        return try SettingsFilePanels.saveText(
            md,
            defaultName: ChatExportLogic.defaultFileName(title: "\(title) debug", ext: "md"),
            contentType: .plainText,
            title: "Export Debug Transcript"
        )
    }

    /// Renders a chat transcript to a paginated PDF using `PrintRenderer` + `PrintTextView` and saves it via NSSavePanel.
    static func exportPDF(
        session: API.ChatSession,
        messages: [API.ChatMessage],
        eventsByRunId: [String: [API.RunEvent]],
        includeToolTraces: Bool = false
    ) throws -> URL? {
        let defaultName = ChatExportLogic.defaultFileName(title: ChatNav.chatTitle(session.title), ext: "pdf")
        guard let url = SettingsFilePanels.pickSaveURL(
            defaultName: defaultName,
            contentTypes: [.pdf],
            title: "Export Chat as PDF"
        ) else {
            return nil
        }

        let document = ChatExportLogic.printDocument(
            session: session,
            messages: messages,
            eventsByRunId: eventsByRunId,
            includeToolTraces: includeToolTraces
        )
        let info = PrintRenderer.printInfo()
        let width = PrintRenderer.printableWidth(info)
        let rendered = PrintRenderer.render(document, width: width)
        let view = PrintTextView(text: rendered, title: document.title, width: width)
        let rect = NSRect(origin: .zero, size: view.bounds.size)
        let op = NSPrintOperation.pdfOperation(with: view, inside: rect, toPath: url.path, printInfo: info)
        op.showsPrintPanel = false
        op.showsProgressPanel = false
        let ok = op.run()
        if !ok {
            throw NSError(domain: "VesperChatExport", code: 1, userInfo: [NSLocalizedDescriptionKey: "Failed to write PDF file."])
        }
        return url
    }
}
