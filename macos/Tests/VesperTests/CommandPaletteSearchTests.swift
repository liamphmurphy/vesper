import Foundation
import Testing
@testable import Vesper
import VesperCore

/// Records the URLs the palette asks the API for and answers every search with
/// `respond` (an empty result by default).
private final class SearchRecorder: @unchecked Sendable {
    private let lock = NSLock()
    private var urls: [URLComponents] = []
    private let respond: @Sendable (URLComponents) -> String

    init(respond: @escaping @Sendable (URLComponents) -> String = { _ in #"{"hits":[],"counts":{}}"# }) {
        self.respond = respond
    }

    var searches: [URLComponents] {
        lock.withLock { urls.filter { $0.path == "/api/v1/search" } }
    }

    /// Keyword-only searches (`semantic=false`).
    var keywordSearches: [URLComponents] {
        searches.filter { $0.query("semantic") == "false" }
    }

    /// Fused keyword + semantic searches (no `semantic` parameter).
    var fusedSearches: [URLComponents] {
        searches.filter { $0.query("semantic") == nil }
    }

    var transport: HTTPTransport {
        { [self] request in
            let url = request.url!
            let components = URLComponents(url: url, resolvingAgainstBaseURL: false)!
            lock.withLock { urls.append(components) }
            let body = Data(respond(components).utf8)
            return (body, HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!)
        }
    }
}

private extension URLComponents {
    func query(_ name: String) -> String? {
        queryItems?.first { $0.name == name }?.value
    }
}

private let zephyrChatId = "11111111-1111-4111-8111-111111111111"
private let relatedPageId = "22222222-2222-4222-8222-222222222222"

/// A chat search hit for the "Zephyr launch plan" chat.
private let zephyrChatHit = """
{"target":{"kind":"chat","id":"\(zephyrChatId)","title":"Zephyr launch plan","href":"/chat/\(zephyrChatId)"},"snippet":"«Zephyr» launch plan","score":9,"detail":"Coder"}
"""

/// A page only the semantic blend finds.
private let relatedPageHit = """
{"target":{"kind":"artifact","artifact_type":"note","id":"\(relatedPageId)","title":"Westerly winds","path":"Notes/Westerly winds","href":"/knowledge/\(relatedPageId)"},"snippet":"Westerly winds","score":3,"detail":"Notes"}
"""

@MainActor
@Suite("CommandPalette global search")
struct CommandPaletteSearchTests {
    private func makeModel(_ recorder: SearchRecorder?) -> CommandPaletteModel {
        let model = CommandPaletteModel()
        if let recorder {
            let client = APIClient(baseURL: URL(string: "http://localhost:8080")!, sessionToken: "tok", transport: recorder.transport)
            model.clientProvider = { client }
        }
        return model
    }

    private func waitUntil(_ done: () -> Bool) async {
        for _ in 0..<200 where !done() {
            try? await Task.sleep(for: .milliseconds(10))
        }
    }

    private func waitForSearches(_ model: CommandPaletteModel) async {
        await waitUntil { !model.isSearching && !model.isLoadingRelated }
    }

    /// Seeds the local matcher with one recent chat, the way `open` loads recents.
    private func seedRecentChat(_ model: CommandPaletteModel) {
        model.recent = [
            CommandPaletteLink(id: zephyrChatId, title: "Zephyr launch plan", meta: "chat", href: "/chat/\(zephyrChatId)", kind: "Chats"),
        ]
        model.reloadLocalCandidates()
    }

    @Test("global search asks for persona-made pages so ⌘K reaches them")
    func globalSearchIncludesAgentPages() async {
        let recorder = SearchRecorder()
        let model = makeModel(recorder)
        model.includeAgent = false // The Knowledge-only chip doesn't narrow global search.
        model.query = "zephyr"
        model.scheduleSearch(immediate: true)
        await waitForSearches(model)

        let searches = recorder.searches
        #expect(searches.count == 2)
        #expect(searches.allSatisfy { $0.query("q") == "zephyr" })
        #expect(searches.allSatisfy { $0.query("include_agent") == "true" })
        // Keyword hits first, then the fused keyword + semantic results.
        #expect(searches.first?.query("semantic") == "false")
        #expect(searches.last?.query("semantic") == nil)
    }

    @Test("picking a type chip reuses the all-types results and fetches only that type")
    func typeChipReusesAllTypesResults() async {
        let recorder = SearchRecorder()
        let model = makeModel(recorder)
        model.query = "zephyr"
        model.scheduleSearch(immediate: true)
        await waitForSearches(model)
        #expect(recorder.keywordSearches.count == 1)
        #expect(recorder.fusedSearches.count == 1)

        model.pickType(.chat)
        await waitForSearches(model)

        let keyword = recorder.keywordSearches
        #expect(keyword.count == 2)
        #expect(keyword.last?.query("kind") == "chat")
        #expect(keyword.last?.query("include_agent") == "true")
        let fused = recorder.fusedSearches
        #expect(fused.count == 2)
        #expect(fused.last?.query("kind") == "chat")
        #expect(model.allSearchResponse != nil)
    }

    @Test("local title matches show synchronously, before any server answer")
    func localRowsAppearSynchronously() {
        let model = makeModel(nil) // No client: only local matching can produce rows.
        seedRecentChat(model)

        model.query = "zlp" // Fuzzy: Z(ephyr) l(aunch) p(lan).

        let top = model.sections.first { $0.id == "top-hits" }
        #expect(top?.rows.map(\.id) == ["chat-\(zephyrChatId)"])
        #expect(top?.rows.first?.title == "Zephyr launch plan")
        let highlighted = top?.rows.first?.titleMatchParts?.filter(\.match).map(\.text).joined()
        #expect(highlighted?.lowercased() == "zlp")

        // The cache follows the query: a non-matching query drops the row.
        model.query = "qqq"
        #expect(model.sections.first { $0.id == "top-hits" } == nil)
    }

    @Test("a server hit replaces the local row for the same target")
    func serverHitsDedupeLocalRows() async {
        let recorder = SearchRecorder { _ in
            #"{"hits":[\#(zephyrChatHit)],"counts":{"chat":1}}"#
        }
        let model = makeModel(recorder)
        seedRecentChat(model)
        model.query = "zephyr"
        let localTop = model.sections.first { $0.id == "top-hits" }?.rows.first
        #expect(localTop?.subtitle?.contains("Coder") != true)

        await waitUntil { model.allSearchResponse != nil }
        await waitForSearches(model)

        let rows = model.flatRows.filter { $0.href == "/chat/\(zephyrChatId)" }
        #expect(rows.count == 1)
        // Same place (Top hits), now the server's row: it knows the persona.
        let top = model.sections.first { $0.id == "top-hits" }?.rows.first
        #expect(top?.id == "chat-\(zephyrChatId)")
        #expect(top?.subtitle?.contains("Coder") == true)
        #expect(model.sections.contains { $0.id == "group-chat" } == false)
        #expect(model.sections.contains { $0.id == "related" } == false)
    }

    @Test("hits only the semantic blend finds land in their own Related section, last")
    func semanticOnlyHitsLandInRelated() async {
        let recorder = SearchRecorder { url in
            if url.query("semantic") == "false" {
                return #"{"hits":[\#(zephyrChatHit)],"counts":{"chat":1}}"#
            }
            return #"{"hits":[\#(relatedPageHit),\#(zephyrChatHit)],"counts":{"chat":1,"page":1}}"#
        }
        let model = makeModel(recorder)
        model.query = "zephyr"
        model.scheduleSearch(immediate: true)
        await waitUntil { model.allSearchResponse != nil }
        await waitForSearches(model)

        let sections = model.sections
        #expect(sections.last?.id == "related")
        let related = sections.last?.rows ?? []
        #expect(related.map(\.id) == ["page-\(relatedPageId)"])
        // The keyword hit stays in its group and isn't repeated in Related.
        let chatRows = model.flatRows.filter { $0.href == "/chat/\(zephyrChatId)" }
        #expect(chatRows.count == 1)
        #expect(sections.first { $0.id == "group-chat" }?.rows.contains { $0.id == "chat-\(zephyrChatId)" } == true)
    }

    @Test("Related from an older query never shows for a newer one")
    func staleRelatedIsHidden() async {
        let recorder = SearchRecorder { url in
            if url.query("semantic") == "false" { return #"{"hits":[],"counts":{}}"# }
            return #"{"hits":[\#(relatedPageHit)],"counts":{"page":1}}"#
        }
        let model = makeModel(recorder)
        model.query = "zephyr"
        model.scheduleSearch(immediate: true)
        await waitForSearches(model)
        #expect(model.sections.contains { $0.id == "related" })

        model.query = "westerly"
        #expect(model.sections.contains { $0.id == "related" } == false)
    }
}
