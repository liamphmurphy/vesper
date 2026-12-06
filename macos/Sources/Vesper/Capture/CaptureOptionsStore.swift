import Foundation
import Observation
import VesperCore

/// Personas for Quick Capture and the send picker, from GET /api/v1/personas.
/// Refreshed every 10 minutes and whenever a panel opens on stale data.
@MainActor
@Observable
final class CaptureOptionsStore {
    private(set) var personas: [PersonaSummary] = []
    private(set) var defaultPersonaId = ""
    private(set) var reachable = true
    @ObservationIgnored private var refreshedAt: Date?
    @ObservationIgnored private var timer: Timer?
    @ObservationIgnored private var inFlight = false
    @ObservationIgnored var clientProvider: () -> APIClient? = { nil }

    func start() {
        timer?.invalidate()
        timer = Timer.scheduledTimer(withTimeInterval: 10 * 60, repeats: true) { [weak self] _ in
            Task { @MainActor in await self?.refresh() }
        }
        Task { await refresh() }
    }

    /// Refreshes when the data is older than `maxAge` seconds.
    func refreshIfStale(maxAge: TimeInterval = 60) async {
        if let at = refreshedAt, Date().timeIntervalSince(at) < maxAge { return }
        await refresh()
    }

    func refresh() async {
        guard !inFlight, let client = clientProvider() else { return }
        inFlight = true
        defer { inFlight = false }
        let personaData = try? await client.request("GET", "/api/v1/personas")
        reachable = personaData != nil
        if let personaData {
            let list = CaptureOptions.parsePersonas(personaData)
            personas = list.personas
            defaultPersonaId = list.defaultPersonaId
        }
        if reachable { refreshedAt = Date() }
    }
}
