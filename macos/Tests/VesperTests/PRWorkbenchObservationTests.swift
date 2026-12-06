import Foundation
import Testing
import VesperCore
@testable import Vesper

@MainActor
@Suite("PRWorkbenchObservation")
struct PRWorkbenchObservationTests {
    private actor RequestRecorder {
        private(set) var paths: [String] = []

        func record(_ path: String) {
            paths.append(path)
        }

        func clear() {
            paths.removeAll()
        }
    }

    private func makeStore(recorder: RequestRecorder) -> QueryStore {
        let baseURL = URL(string: "http://127.0.0.1:8080")!
        let client = APIClient(baseURL: baseURL, auth: .bearer("test-token")) { req in
            let path = req.url?.path ?? ""
            let query = req.url?.query.map { "?\($0)" } ?? ""
            await recorder.record("\(path)\(query)")
            let response = HTTPURLResponse(
                url: req.url ?? baseURL,
                statusCode: 200,
                httpVersion: nil,
                headerFields: ["Content-Type": "application/json"]
            )!
            // Return minimal valid JSON or empty object; QueryStore only needs the transport to be invoked.
            return (Data("{}".utf8), response)
        }
        return QueryStore(client: client)
    }

    @Test("observation tracker transitions cleanly across scope switches, queue->detail->other PR, and disappear")
    func observationTrackerTransitionsAndStopsLeakedObservers() async {
        let recorder = RequestRecorder()
        let store = makeStore(recorder: recorder)
        var tracker = PRWorkbenchObservationTracker()

        let allListKey = PRWorkbenchAPI.listPRs(scope: PRQueueScope.all.apiScope, refresh: false).key
        let reviewReqScope = PRQueueScope.reviewRequested
        let reviewReqKey = PRWorkbenchAPI.listPRs(scope: reviewReqScope.apiScope, refresh: false).key
        let pr42 = PRWorkbenchScreen.PRTarget(owner: "acme", repo: "app", number: 42)
        let pr99 = PRWorkbenchScreen.PRTarget(owner: "acme", repo: "app", number: 99)
        let pr42Key = PRWorkbenchAPI.getPRDetail(owner: "acme", repo: "app", number: 42).key
        let pr99Key = PRWorkbenchAPI.getPRDetail(owner: "acme", repo: "app", number: 99).key

        // 1. Initial queue view (.all, no target)
        tracker.sync(scope: .all, target: nil, in: store)
        #expect(tracker.observedKeys == [allListKey])

        // Idempotent re-sync does not duplicate observers.
        tracker.sync(scope: .all, target: nil, in: store)
        #expect(tracker.observedKeys == [allListKey])

        // 2. Scope switch: .all -> .reviewRequested stops .all and observes .reviewRequested
        tracker.sync(scope: reviewReqScope, target: nil, in: store)
        #expect(tracker.observedKeys == [reviewReqKey])

        // 3. Queue -> PR #42 detail: keeps list observed and observes PR #42 detail
        tracker.sync(scope: reviewReqScope, target: pr42, in: store)
        #expect(tracker.observedKeys == [reviewReqKey, pr42Key])

        // 4. PR #42 -> PR #99: stops #42 and observes #99
        tracker.sync(scope: reviewReqScope, target: pr99, in: store)
        #expect(tracker.observedKeys == [reviewReqKey, pr99Key])

        // Verify live invalidation only refetches currently observed queries (reviewRequested + #99),
        // never leaked .all or #42.
        await recorder.clear()
        store.invalidate(PRWorkbenchAPI.listInvalidation)
        store.invalidate(PRWorkbenchAPI.detailInvalidation(owner: "acme", repo: "app", number: 42))
        store.invalidate(PRWorkbenchAPI.detailInvalidation(owner: "acme", repo: "app", number: 99))

        for _ in 0..<50 {
            if await recorder.paths.count >= 2 { break }
            try? await Task.sleep(for: .milliseconds(25))
        }
        // Allow a short window for any unexpected extra refetches to surface.
        try? await Task.sleep(for: .milliseconds(100))

        let fetched = await recorder.paths
        #expect(fetched.contains(where: { $0.contains("scope=\(reviewReqScope.apiScope)") }))
        #expect(fetched.contains(where: { $0.contains("/acme/app/99") }))
        #expect(!fetched.contains(where: { $0.contains("scope=\(PRQueueScope.all.apiScope)") }))
        #expect(!fetched.contains(where: { $0.contains("/acme/app/42") }))

        // 5. Detail -> Queue: stops #99, keeps reviewRequested
        tracker.sync(scope: reviewReqScope, target: nil, in: store)
        #expect(tracker.observedKeys == [reviewReqKey])

        // 6. Disappear: stops all observers
        tracker.stopAll(in: store)
        #expect(tracker.observedKeys.isEmpty)

        await recorder.clear()
        store.invalidate(PRWorkbenchAPI.listInvalidation)
        store.invalidate(PRWorkbenchAPI.detailInvalidation(owner: "acme", repo: "app", number: 99))
        try? await Task.sleep(for: .milliseconds(250))
        let afterStop = await recorder.paths
        #expect(afterStop.isEmpty)
    }

    @Test("userFacingErrorMessage formats APIError with friendly userMessage instead of raw Swift enum description")
    func friendlyAPIErrorFormatting() {
        #expect(PRWorkbenchScreen.userFacingErrorMessage(APIError.unauthorized) == "Vesper isn't signed in.")
        #expect(PRWorkbenchScreen.userFacingErrorMessage(APIError.timeout) == "Vesper didn't answer in time.")
        #expect(PRWorkbenchScreen.userFacingErrorMessage(APIError.unreachable) == "Vesper isn't reachable.")
        #expect(
            PRWorkbenchScreen.userFacingErrorMessage(APIError.http(status: 403, message: "GitHub rate limit exceeded"))
                == "GitHub rate limit exceeded"
        )
        #expect(
            PRWorkbenchScreen.userFacingErrorMessage(APIError.decoding("typeMismatch"))
                == "Vesper sent something unexpected."
        )

        struct PlainError: LocalizedError {
            var errorDescription: String? { "Custom local failure" }
        }
        #expect(PRWorkbenchScreen.userFacingErrorMessage(PlainError()) == "Custom local failure")
    }
}
