import Foundation
import Observation
import WatchConnectivity
import WidgetKit

@MainActor
@Observable
final class WispWatchConnection: NSObject, WCSessionDelegate {
    private(set) var decisions: [WispWatchDecision] = []
    private(set) var status = WispWatchSnapshot.read()
    private(set) var busy = false
    private(set) var loaded = false
    private(set) var error: String?
    private(set) var reachable = false

    func activate() {
        let session = WCSession.default
        session.delegate = self
        session.activate()
    }

    var prompt = ""
    private(set) var draftOpened = false

    func handOffDraft() {
        draftOpened = false
        send(.draft(prompt))
    }

    func refresh() { send(.review) }

    func decide(_ decision: WispWatchDecision, _ action: WispWatchAction) {
        guard decisions.contains(decision), error == nil else { return }
        send(.decide(decision, action))
    }

    private func send(_ request: WispWatchRequest) {
        guard !busy else { return }
        guard reachable, let data = try? JSONEncoder().encode(request) else {
            error = "Open Vesper on your iPhone to connect to your server, then retry."
            return
        }
        busy = true
        error = nil
        WCSession.default.sendMessageData(data) { data in
            let reply = try? JSONDecoder().decode(WispWatchReply.self, from: data)
            Task { @MainActor in
                self.busy = false
                guard let reply else {
                    self.error = "Couldn’t read the response. Refresh before trying again."
                    return
                }
                self.error = reply.error
                if case .draft = request {
                    if reply.draftOpened == true {
                        self.prompt = ""
                        self.draftOpened = true
                    } else if reply.error == nil {
                        self.error = "Update Vesper on iPhone to send an errand."
                    }
                    return
                }
                if reply.error == nil {
                    self.loaded = true
                    self.decisions = reply.decisions
                    if let status = reply.status, let data = try? JSONEncoder().encode(status) {
                        self.apply(data)
                    }
                }
            }
        } errorHandler: { _ in
            Task { @MainActor in
                self.busy = false
                self.error = "Couldn’t reach Vesper on your iPhone. Refresh before trying again."
            }
        }
    }

    private func apply(_ data: Data) {
        let next = try? JSONDecoder().decode(WispWatchSnapshot.self, from: data)
        if let next, let status, next.checkedAt < status.checkedAt { return }
        status = next
        let defaults = UserDefaults(suiteName: WispWatchSnapshot.suite)
        if next == nil {
            defaults?.removeObject(forKey: WispWatchSnapshot.contextKey)
            decisions = []
            loaded = false
        } else {
            defaults?.set(data, forKey: WispWatchSnapshot.contextKey)
        }
        WidgetCenter.shared.reloadTimelines(ofKind: WispWatchSnapshot.widgetKind)
    }

    nonisolated func session(
        _ session: WCSession, activationDidCompleteWith activationState: WCSessionActivationState, error: Error?
    ) {
        let data = session.receivedApplicationContext[WispWatchSnapshot.contextKey] as? Data
        let reachable = session.isReachable
        Task { @MainActor in
            self.reachable = reachable
            if let data { self.apply(data) }
            if reachable { self.refresh() }
        }
    }

    nonisolated func sessionReachabilityDidChange(_ session: WCSession) {
        let reachable = session.isReachable
        Task { @MainActor in
            self.reachable = reachable
            if reachable { self.refresh() }
        }
    }

    nonisolated func session(_ session: WCSession, didReceiveApplicationContext applicationContext: [String: Any]) {
        guard let data = applicationContext[WispWatchSnapshot.contextKey] as? Data else { return }
        Task { @MainActor in self.apply(data) }
    }
}
