import Foundation
import Testing
@testable import Vesper
import VesperCore

/// Records the URLs the palette asks the API for and answers every search
/// with an empty result.
private final class SearchRecorder: @unchecked Sendable {
    private let lock = NSLock()
    private var urls: [URLComponents] = []

    var searches: [URLComponents] {
        lock.withLock { urls.filter { $0.path == "/api/v1/search" } }
    }

    var transport: HTTPTransport {
        { [self] request in
            let url = request.url!
            lock.withLock { urls.append(URLComponents(url: url, resolvingAgainstBaseURL: false)!) }
            let body = Data(#"{"hits":[],"counts":{}}"#.utf8)
            return (body, HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!)
        }
    }
}

private extension URLComponents {
    func query(_ name: String) -> String? {
        queryItems?.first { $0.name == name }?.value
    }
}

@MainActor
@Suite("CommandPalette global search")
struct CommandPaletteSearchTests {
    private func makeModel(_ recorder: SearchRecorder) -> CommandPaletteModel {
        let client = APIClient(baseURL: URL(string: "http://localhost:8080")!, sessionToken: "tok", transport: recorder.transport)
        let model = CommandPaletteModel()
        model.clientProvider = { client }
        return model
    }

    private func waitUntil(_ done: () -> Bool) async {
        for _ in 0..<200 where !done() {
            try? await Task.sleep(for: .milliseconds(10))
        }
    }

    @Test("global search asks for persona-made pages so ⌘K reaches them")
    func globalSearchIncludesAgentPages() async {
        let recorder = SearchRecorder()
        let model = makeModel(recorder)
        model.includeAgent = false // The Knowledge-only chip doesn't narrow global search.
        model.query = "zephyr"
        model.scheduleSearch(immediate: true)
        await waitUntil { !model.isSearching }

        let searches = recorder.searches
        #expect(searches.count == 1)
        #expect(searches.first?.query("q") == "zephyr")
        #expect(searches.first?.query("include_agent") == "true")
    }

    @Test("picking a type chip reuses the all-types results and fetches only that type")
    func typeChipReusesAllTypesResults() async {
        let recorder = SearchRecorder()
        let model = makeModel(recorder)
        model.query = "zephyr"
        model.scheduleSearch(immediate: true)
        await waitUntil { !model.isSearching }
        #expect(recorder.searches.count == 1)

        model.pickType(.chat)
        await waitUntil { !model.isSearching }

        let searches = recorder.searches
        #expect(searches.count == 2)
        #expect(searches.last?.query("kind") == "chat")
        #expect(searches.last?.query("include_agent") == "true")
        #expect(model.allSearchResponse != nil)
    }
}
