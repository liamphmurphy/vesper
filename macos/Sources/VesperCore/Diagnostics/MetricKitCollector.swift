import Foundation
import MetricKit
import os

/// Hands MetricKit's payloads to a `DiagnosticsStore`. Stays thin: naming, pruning and export live
/// in the store. Uses MXMetricManager because its replacement, MetricManager, needs macOS/iOS 27.
public final class MetricKitCollector: NSObject, MXMetricManagerSubscriber, @unchecked Sendable {
    public let store: DiagnosticsStore
    private let lock = NSLock()
    private let log = Logger(subsystem: "com.vesper.app", category: "Diagnostics")

    public init(store: DiagnosticsStore) {
        self.store = store
    }

    /// Subscribes, then stores what arrived before this launch subscribed (a crash in the
    /// previous launch is delivered then).
    public func start() {
        let manager = MXMetricManager.shared
        manager.add(self)
        let past = manager.pastDiagnosticPayloads.map { $0.jsonRepresentation() }
        let pastMetrics = manager.pastPayloads.map { $0.jsonRepresentation() }
        Task.detached(priority: .utility) { [self] in
            save(past, kind: .diagnostic)
            save(pastMetrics, kind: .metric)
        }
    }

    public func stop() {
        MXMetricManager.shared.remove(self)
    }

    public func didReceive(_ payloads: [MXDiagnosticPayload]) {
        save(payloads.map { $0.jsonRepresentation() }, kind: .diagnostic)
    }

    public func didReceive(_ payloads: [MXMetricPayload]) {
        save(payloads.map { $0.jsonRepresentation() }, kind: .metric)
    }

    // MetricKit calls in on its own queue; the lock keeps the duplicate check and the naming in
    // `save` from racing the launch-time ingest.
    private func save(_ payloads: [Data], kind: DiagnosticsKind) {
        guard !payloads.isEmpty else { return }
        lock.lock()
        defer { lock.unlock() }
        for json in payloads {
            do {
                try store.save(json, kind: kind)
            } catch {
                log.error("couldn't store a \(kind.rawValue, privacy: .public) payload: \(error.localizedDescription, privacy: .public)")
            }
        }
    }
}
