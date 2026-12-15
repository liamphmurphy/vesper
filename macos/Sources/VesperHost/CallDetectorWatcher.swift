import AppKit
import CoreAudio
import Foundation
import VesperCore

/// Watches for active macOS video/audio calls (Zoom, Teams, FaceTime, Webex, Slack) combined
/// with live CoreAudio microphone activity, binds any overlapping Calendar event (±10 minutes),
/// and surfaces a single non-nagging prompt to start the bot-free local Meeting Co-Pilot.
@MainActor
@Observable
final class CallDetectorWatcher {
    struct DetectedCall: Equatable, Identifiable, Sendable {
        let id: String
        let appName: String
        let bundleId: String
        let calendarEventId: String?
        let suggestedTitle: String
        let attendees: [RecordingAttendee]
        let detectedAt: Date
    }

    /// Currently active detected call (cleared on dismiss or when call audio stops).
    private(set) var activeCall: DetectedCall?

    @ObservationIgnored private var client: APIClient?
    @ObservationIgnored private var onPrompt: (@MainActor (DetectedCall) -> Void)?
    @ObservationIgnored private var pollTask: Task<Void, Never>?
    @ObservationIgnored private var dedupEntries: [ShCallDedupEntry] = []

    private static let pollInterval: Duration = .seconds(10)

    func start(client: APIClient, onPrompt: @escaping @MainActor (DetectedCall) -> Void) {
        stop()
        self.client = client
        self.onPrompt = onPrompt

        pollTask = Task { @MainActor [weak self] in
            // Initial check after a brief settle delay so app launch stays snappy.
            try? await Task.sleep(for: .seconds(2))
            while !Task.isCancelled {
                guard let self else { break }
                await self.pollOnce()
                try? await Task.sleep(for: Self.pollInterval)
            }
        }
    }

    func stop() {
        pollTask?.cancel()
        pollTask = nil
        client = nil
        onPrompt = nil
        activeCall = nil
    }

    func dismiss(callId: String) {
        if activeCall?.id == callId {
            activeCall = nil
        }
    }

    /// Builds a deep-link route into `/recorder` that pre-fills title + Calendar event link and
    /// triggers recording automatically.
    static func recorderHref(for call: DetectedCall) -> String {
        shCallRecorderHref(suggestedTitle: call.suggestedTitle, calendarEventId: call.calendarEventId)
    }

    // MARK: - Polling

    private func pollOnce() async {
        guard let client else { return }

        let runningBundleIds = NSWorkspace.shared.runningApplications.compactMap(\.bundleIdentifier)
        let micRunning = Self.isDefaultInputDeviceRunning()
        guard shCallDetectMeetingApp(runningBundleIds: runningBundleIds) != nil, micRunning else {
            activeCall = nil
            return
        }

        let now = Date()
        let nowSecs = now.timeIntervalSince1970
        let events = await fetchNearbyCalendarEvents(client: client, nowSecs: nowSecs)
        let candidates = events.map { event in
            ShCallCalendarCandidate(
                id: event.id,
                title: event.title,
                startEpochSecs: APIDate.parse(event.startAt)?.timeIntervalSince1970,
                allDay: event.allDay,
                status: event.status
            )
        }

        let eval = shCallEvaluate(
            runningBundleIds: runningBundleIds,
            micRunning: micRunning,
            nowEpochSecs: nowSecs,
            candidates: candidates,
            dedupEntries: dedupEntries
        )
        dedupEntries = eval.updatedDedupEntries
        if eval.clearActiveCall {
            activeCall = nil
            return
        }
        guard eval.shouldPrompt, let app = eval.matchedApp else { return }

        let matchingEvent = eval.matchedEventId.flatMap { id in events.first { $0.id == id } }
        let attendees: [RecordingAttendee] = (matchingEvent?.attendees ?? []).map { att in
            RecordingAttendee(name: att.name, email: att.email, status: att.status)
        }

        let detected = DetectedCall(
            id: UUID().uuidString,
            appName: app.displayName,
            bundleId: app.bundleId,
            calendarEventId: eval.matchedEventId,
            suggestedTitle: eval.suggestedTitle,
            attendees: attendees,
            detectedAt: now
        )

        activeCall = detected
        onPrompt?(detected)
    }

    private func fetchNearbyCalendarEvents(client: APIClient, nowSecs: TimeInterval) async -> [CalendarEvent] {
        let window = shCallCalendarWindow(nowEpochSecs: nowSecs)
        let startISO = CalendarLogic.isoString(from: Date(timeIntervalSince1970: window.startEpochSecs))
        let endISO = CalendarLogic.isoString(from: Date(timeIntervalSince1970: window.endEpochSecs))

        do {
            let res = try await client.send(
                CalendarAPI.listEvents(start: startISO, end: endISO, limit: 10)
            )
            return res.events
        } catch {
            return []
        }
    }

    nonisolated private static func isDefaultInputDeviceRunning() -> Bool {
        var deviceID = AudioDeviceID(kAudioObjectUnknown)
        var size = UInt32(MemoryLayout<AudioDeviceID>.size)
        var address = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDefaultInputDevice,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        let defaultStatus = AudioObjectGetPropertyData(
            AudioObjectID(kAudioObjectSystemObject),
            &address,
            0,
            nil,
            &size,
            &deviceID
        )
        guard defaultStatus == noErr, deviceID != AudioDeviceID(kAudioObjectUnknown) else {
            return false
        }

        var isRunning: UInt32 = 0
        var runSize = UInt32(MemoryLayout<UInt32>.size)
        var runAddress = AudioObjectPropertyAddress(
            mSelector: kAudioDevicePropertyDeviceIsRunningSomewhere,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        let runStatus = AudioObjectGetPropertyData(
            deviceID,
            &runAddress,
            0,
            nil,
            &runSize,
            &isRunning
        )
        return runStatus == noErr && isRunning != 0
    }
}
