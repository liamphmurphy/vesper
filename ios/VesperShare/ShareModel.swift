import Observation
import SwiftUI
import VesperCore

enum ShareAction: String, CaseIterable, Identifiable {
    case saveLink, captureNote, uploadImages, sendToChat

    var id: String { rawValue }

    var title: String {
        switch self {
        case .saveLink: return "Save Link"
        case .captureNote: return "Capture Note"
        case .uploadImages: return "Upload to Library"
        case .sendToChat: return "Send to Chat"
        }
    }

    var detail: String {
        switch self {
        case .saveLink: return "File the link in your Knowledge Inbox"
        case .captureNote: return "Quick note to your Knowledge Inbox"
        case .uploadImages: return "Add the images to your Library"
        case .sendToChat: return "Post it to a recent or new chat"
        }
    }

    var systemImage: String {
        switch self {
        case .saveLink: return "link.badge.plus"
        case .captureNote: return "tray.and.arrow.down"
        case .uploadImages: return "photo.on.rectangle.angled"
        case .sendToChat: return "bubble.left.and.bubble.right"
        }
    }

    var confirmLabel: String {
        switch self {
        case .saveLink, .captureNote: return "Save"
        case .uploadImages: return "Upload"
        case .sendToChat: return "Send"
        }
    }
}

/// Where "Send to Chat" posts: an existing chat, or a new one with a persona ("" is the default).
enum ShareChatTarget: Hashable {
    case newChat(personaId: String)
    case existing(chatId: String)
}

@MainActor
@Observable
final class ShareModel {
    enum Connection {
        case connecting
        case connected(CompanionDirectConnection)
        case failed(String)
    }

    let content: CompanionSharedContent
    let images: [SharedImage]
    let skippedImages: Int
    let actions: [ShareAction]

    var connection: Connection = .connecting
    var action: ShareAction

    var linkTitle: String
    var linkComment = ""
    var noteText: String
    var chatMessage: String
    var chatTarget: ShareChatTarget = .newChat(personaId: "")

    private(set) var personas: [API.Persona] = []
    private(set) var recentChats: [API.ChatSession] = []
    private(set) var working = false
    private(set) var errorMessage: String?
    private(set) var successMessage: String?
    private var activeConnection: CompanionDirectConnection?

    /// How many recent chats "Send to Chat" offers.
    static let recentChatLimit = 15

    init(loaded: ShareItemLoader.Loaded) {
        content = loaded.content
        images = loaded.images
        skippedImages = loaded.skippedImages

        let hasLink = !loaded.content.urls.isEmpty
        let hasText = !loaded.content.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        var available: [ShareAction] = []
        if hasLink { available.append(.saveLink) }
        if hasLink || hasText { available.append(.captureNote) }
        if !loaded.images.isEmpty { available.append(.uploadImages) }
        available.append(.sendToChat)
        actions = available
        action = !loaded.images.isEmpty ? .uploadImages : (available.first ?? .sendToChat)

        let prefilled = CompanionShareLogic.prefilledText(loaded.content)
        linkTitle = CompanionShareLogic.suggestedLinkTitle(loaded.content)
        linkComment = hasLink ? loaded.content.text.trimmingCharacters(in: .whitespacesAndNewlines) : ""
        noteText = prefilled
        chatMessage = prefilled
    }

    var isConnected: Bool {
        if case .connected = connection { return true }
        return false
    }

    var hostName: String? {
        if case .connected(let conn) = connection { return conn.host.hostName }
        return nil
    }

    var canSubmit: Bool {
        guard isConnected, !working, successMessage == nil else { return false }
        switch action {
        case .saveLink: return !content.urls.isEmpty
        case .captureNote: return !noteText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        case .uploadImages: return !images.isEmpty
        case .sendToChat: return !chatMessage.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }
    }

    func disconnect() {
        activeConnection?.invalidate()
        activeConnection = nil
    }

    func connect() async {
        disconnect()
        connection = .connecting
        errorMessage = nil
        do {
            let conn = try await CompanionDirectClient.connect()
            if Task.isCancelled {
                conn.invalidate()
                return
            }
            disconnect()
            activeConnection = conn
            connection = .connected(conn)
            await loadChatChoices(conn.client)
        } catch let error as CompanionDirectClientError {
            connection = .failed(error.userMessage)
        } catch {
            connection = .failed(error.localizedDescription)
        }
    }

    /// Personas and recent chats for "Send to Chat". A failure here only limits the choices to a
    /// new chat with the default persona, so it isn't shown as an error.
    private func loadChatChoices(_ client: APIClient) async {
        async let personaList = try? client.send(API.listPersonas())
        async let chatList = try? client.send(API.listChats(archived: false))
        if let list = await personaList {
            personas = list.personas
            if let defaultId = list.defaultPersonaId, list.personas.contains(where: { $0.id == defaultId }) {
                chatTarget = .newChat(personaId: defaultId)
            }
        }
        if let list = await chatList {
            recentChats = Array(list.chats.filter { !$0.archived }.prefix(Self.recentChatLimit))
        }
    }

    /// Runs the chosen action. Returns true when it succeeded and the sheet can close.
    func submit() async -> Bool {
        guard case .connected(let conn) = connection, canSubmit else { return false }
        working = true
        errorMessage = nil
        defer { working = false }
        do {
            switch action {
            case .saveLink:
                guard let url = content.urls.first else { return false }
                try await sendCapture(conn.client, CompanionShareLogic.savedLinkRequest(url: url, title: linkTitle, comment: linkComment))
                successMessage = "Saved to your Knowledge Inbox."
            case .captureNote:
                try await sendCapture(conn.client, Capture.buildCaptureRequest(CaptureInput(kind: .note, text: noteText)))
                successMessage = "Saved to your Knowledge Inbox."
            case .uploadImages:
                // One at a time keeps a single upload body in memory.
                for image in images {
                    _ = try await conn.client.uploadLibraryItem(
                        fileName: image.prepared.fileName,
                        mime: image.prepared.mime,
                        data: image.prepared.data
                    )
                }
                successMessage = images.count == 1 ? "Uploaded to your Library." : "Uploaded \(images.count) images to your Library."
            case .sendToChat:
                try await sendToChat(conn.client)
            }
            return true
        } catch let error as CaptureError {
            errorMessage = error.message
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
        return false
    }

    private func sendCapture(_ client: APIClient, _ request: Result<APICall, CaptureError>) async throws {
        try await client.send(request.get())
    }

    private func sendToChat(_ client: APIClient) async throws {
        let text = chatMessage.trimmingCharacters(in: .whitespacesAndNewlines)
        var attachmentIds: [String] = []
        for image in images {
            attachmentIds.append(try await client.uploadAttachment(
                fileName: image.prepared.fileName,
                mime: image.prepared.mime,
                data: image.prepared.data
            ))
        }
        let message = API.NewChatMessage(attachmentIds: attachmentIds.isEmpty ? nil : attachmentIds, body: text)
        switch chatTarget {
        case .existing(let chatId):
            let posted = try await client.send(API.postChatMessage(id: chatId, body: message))
            successMessage = "Sent to “\(posted.chat.title)”."
        case .newChat(let personaId):
            _ = try await client.send(API.createChat(body: API.NewChat(
                message: message,
                personaId: personaId.isEmpty ? nil : personaId
            )))
            let persona = personas.first(where: { $0.id == personaId })?.name
            successMessage = persona.map { "Started a chat with \($0)." } ?? "Started a new chat."
        }
    }
}
