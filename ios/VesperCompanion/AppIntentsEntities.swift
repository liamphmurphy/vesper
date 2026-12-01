import AppIntents
import Foundation
import VesperCore

/// Errors an intent reports to Siri or Shortcuts, worded for someone who isn't looking at the app.
enum CompanionIntentError: Error, CustomLocalizedStringResourceConvertible {
    case notPaired
    case unreachable(String)
    case failed(String)

    var message: String {
        switch self {
        case .notPaired: return "Vesper isn't paired with a Mac yet. Open Vesper and scan the pairing code first."
        case .unreachable(let message), .failed(let message): return message
        }
    }

    var localizedStringResource: LocalizedStringResource { "\(message)" }

    static func from(_ error: Error) -> CompanionIntentError {
        if let intentError = error as? CompanionIntentError { return intentError }
        return .failed((error as? APIError)?.userMessage ?? error.localizedDescription)
    }
}

/// Intents and entity queries run in the app's process, possibly launched in the background just
/// for them, so they use the app's one connection and connect it when no scene has yet.
@MainActor
enum CompanionIntentSupport {
    static func client() async throws -> APIClient {
        let connection = CompanionServices.connection
        if let client = connection.apiClient { return client }
        guard connection.state != .unpaired else { throw CompanionIntentError.notPaired }
        await connection.reconnect()
        guard let client = connection.apiClient else {
            if connection.state == .unpaired { throw CompanionIntentError.notPaired }
            throw CompanionIntentError.unreachable(
                connection.lastError ?? "Couldn't reach your Mac on Wi-Fi or Tailscale."
            )
        }
        return client
    }
}

// MARK: - Persona

struct PersonaEntity: AppEntity {
    static var typeDisplayRepresentation: TypeDisplayRepresentation { "Persona" }
    static var defaultQuery: PersonaEntityQuery { PersonaEntityQuery() }

    let id: String
    let name: String
    let handle: String?

    var displayRepresentation: DisplayRepresentation {
        if let handle, !handle.isEmpty {
            return DisplayRepresentation(title: "\(name)", subtitle: "@\(handle)")
        }
        return DisplayRepresentation(title: "\(name)")
    }
}

struct PersonaEntityQuery: EntityStringQuery {
    func entities(for identifiers: [PersonaEntity.ID]) async throws -> [PersonaEntity] {
        let wanted = Set(identifiers)
        return try await Self.all().filter { wanted.contains($0.id) }
    }

    func entities(matching string: String) async throws -> [PersonaEntity] {
        let query = string.trimmingCharacters(in: .whitespacesAndNewlines)
        let all = try await Self.all()
        guard !query.isEmpty else { return all }
        return all.filter {
            $0.name.localizedCaseInsensitiveContains(query) || ($0.handle?.localizedCaseInsensitiveContains(query) ?? false)
        }
    }

    func suggestedEntities() async throws -> [PersonaEntity] {
        try await Self.all()
    }

    private static func all() async throws -> [PersonaEntity] {
        let client = try await CompanionIntentSupport.client()
        do {
            let list = try await client.send(API.listPersonas())
            return list.personas.map { PersonaEntity(id: $0.id, name: $0.name, handle: $0.handle) }
        } catch {
            throw CompanionIntentError.from(error)
        }
    }
}

// MARK: - Chat

struct ChatEntity: AppEntity {
    static var typeDisplayRepresentation: TypeDisplayRepresentation { "Chat" }
    static var defaultQuery: ChatEntityQuery { ChatEntityQuery() }

    let id: String
    let title: String
    let personaName: String?

    init(id: String, title: String, personaName: String?) {
        self.id = id
        self.title = title
        self.personaName = personaName
    }

    init(_ chat: API.ChatSession) {
        self.init(id: chat.id, title: chat.title.isEmpty ? "Untitled chat" : chat.title, personaName: chat.persona?.name)
    }

    var displayRepresentation: DisplayRepresentation {
        if let personaName, !personaName.isEmpty {
            return DisplayRepresentation(title: "\(title)", subtitle: "\(personaName)")
        }
        return DisplayRepresentation(title: "\(title)")
    }
}

struct ChatEntityQuery: EntityStringQuery {
    /// How many recent chats Shortcuts offers to pick from.
    static let suggestionLimit = 25

    func entities(for identifiers: [ChatEntity.ID]) async throws -> [ChatEntity] {
        let client = try await CompanionIntentSupport.client()
        let recent = try await Self.recent(client)
        var found: [ChatEntity] = []
        for id in identifiers {
            if let chat = recent.first(where: { $0.id == id }) {
                found.append(chat)
            } else if let chat = try? await client.send(API.getChat(id: id)) {
                // A shortcut saved with an older chat still resolves it.
                found.append(ChatEntity(chat))
            }
        }
        return found
    }

    func entities(matching string: String) async throws -> [ChatEntity] {
        let query = string.trimmingCharacters(in: .whitespacesAndNewlines)
        let recent = try await Self.recent(try await CompanionIntentSupport.client())
        guard !query.isEmpty else { return recent }
        return recent.filter {
            $0.title.localizedCaseInsensitiveContains(query) || ($0.personaName?.localizedCaseInsensitiveContains(query) ?? false)
        }
    }

    func suggestedEntities() async throws -> [ChatEntity] {
        try await Self.recent(try await CompanionIntentSupport.client())
    }

    private static func recent(_ client: APIClient) async throws -> [ChatEntity] {
        do {
            let list = try await client.send(API.listChats(archived: false))
            return list.chats.filter { !$0.archived }.prefix(suggestionLimit).map(ChatEntity.init)
        } catch {
            throw CompanionIntentError.from(error)
        }
    }
}
