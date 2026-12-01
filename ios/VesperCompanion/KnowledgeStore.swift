import Observation
import SwiftUI
import VesperCore

/// Where the Knowledge tab's NavigationStack can go.
enum KnowledgeRoute: Hashable {
    case page(String)
    case folder(String)
}

/// Every Knowledge page the phone lists, shared by the home screen, the folder browser, wikilink
/// resolution and the "File into folder" picker so they agree on one copy.
@MainActor
@Observable
final class KnowledgeStore {
    private(set) var pages: [KnowledgePageRow] = []
    private(set) var loading = false
    private(set) var loadedOnce = false
    var errorMessage: String?

    var client: APIClient? { connection.apiClient }

    @ObservationIgnored private let connection: CompanionConnectionManager

    /// The first page of the explorer list; cached so the tab opens with something while offline.
    private static let firstPageReq = KnowledgeAPI.listPages(limit: 200)

    init(connection: CompanionConnectionManager) {
        self.connection = connection
    }

    func load(silent: Bool = false) async {
        let store = connection.queryStore
        if !loadedOnce, let cached = store.entry(Self.firstPageReq).data {
            pages = cached.rows
        }
        guard let client = connection.apiClient else { return }
        if !silent { loading = true }
        defer { loading = false }

        let entry = await store.refetch(Self.firstPageReq)
        guard let first = entry.data, entry.error == nil else {
            if !silent { errorMessage = entry.error?.userMessage ?? "Couldn't load your pages." }
            return
        }
        if first.hasMore {
            do {
                pages = try await KnowledgeAPI.fetchAllPages(includeAgent: false, using: client)
            } catch {
                pages = first.rows
                if !silent { errorMessage = Self.message(error) }
                return
            }
        } else {
            pages = first.rows
        }
        errorMessage = nil
        loadedOnce = true
    }

    func search(_ text: String) async throws -> [KnowledgePageRow] {
        guard let client = connection.apiClient else { throw APIError.unreachable }
        return try await client.send(KnowledgeAPI.listPages(q: text, limit: 50)).rows
    }

    /// Opens (creating if needed) today's daily note on the phone's calendar and returns it.
    func dailyNote() async throws -> KnowledgePage {
        guard let client = connection.apiClient else { throw APIError.unreachable }
        let page = try await client.send(KnowledgeAPI.dailyNote(date: CompanionKnowledgeLogic.Pages.dailyNoteDate()))
        await load(silent: true)
        return page
    }

    /// The page a `[[link]]` names: matched against the listed pages first, then asked of the server
    /// (it also knows aliases and pages the list leaves out).
    func resolve(_ target: String) async -> String? {
        if let row = CompanionKnowledgeLogic.Wikilinks.resolve(target, in: pages) { return row.id }
        guard let client = connection.apiClient,
              let response = try? await client.send(API.resolveLinks(ref: ["[[\(target)]]"])),
              let link = response.links.first,
              link.target.kind == .artifact
        else { return nil }
        return link.target.id
    }

    static func message(_ error: Error) -> String {
        (error as? APIError)?.userMessage ?? error.localizedDescription
    }
}
