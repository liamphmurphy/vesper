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
    @ObservationIgnored private var promptedAtByKey: [String: Date] = [:]

    private static let pollInterval: Duration = .seconds(10)
    private static let dedupWindowSeconds: TimeInterval = 30 * 60
    private static let calendarWindowSeconds: TimeInterval = 10 * 60

    private static let meetingApps: [(bundleId: String, displayName: String)] = [
        ("us.zoom.xos", "Zoom"),
        ("com.microsoft.teams2", "Microsoft Teams"),
        ("com.microsoft.teams", "Microsoft Teams"),
        ("com.apple.FaceTime", "FaceTime"),
        ("com.cisco.webexmeetingsapp", "Webex"),
        ("com.tinyspeck.slackmacgap", "Slack"),
    ]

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
        var components = URLComponents()
        components.path = "/recorder"
        var items: [URLQueryItem] = [
            URLQueryItem(name: "auto_title", value: call.suggestedTitle),
        ]
        if let eventId = call.calendarEventId, !eventId.isEmpty {
            items.append(URLQueryItem(name: "calendar_event_id", value: eventId))
        }
        items.append(URLQueryItem(name: "auto_start", value: "1"))
        components.queryItems = items
        return components.string ?? "/recorder?auto_start=1"
    }

    // MARK: - Polling

    private func pollOnce() async {
        guard let client else { return }

        guard let runningApp = Self.detectRunningMeetingApp() else {
            activeCall = nil
            return
        }

        // Only trigger when a microphone / input device is actively running somewhere,
        // avoiding false positives from idle Slack or Zoom windows.
        let micRunning = Self.isDefaultInputDeviceRunning()
        guard micRunning else {
            activeCall = nil
            return
        }

        let now = Date()
        pruneExpiredDedupEntries(now: now)

        // Query upcoming/in-progress Calendar events within ±10 minutes to pre-bind metadata.
        let matchingEvent = await fetchNearbyCalendarEvent(client: client, now: now)
        let eventId = matchingEvent?.id
        let dedupKey = "\(runningApp.displayName)|\(eventId ?? "")"

        if let lastPrompt = promptedAtByKey[dedupKey],
           now.timeIntervalSince(lastPrompt) < Self.dedupWindowSeconds {
            return
        }

        let suggestedTitle: String = {
            if let title = matchingEvent?.title.trimmingCharacters(in: .whitespacesAndNewlines),
               !title.isEmpty {
                return title
            }
            return "\(runningApp.displayName) Call"
        }()

        let attendees: [RecordingAttendee] = (matchingEvent?.attendees ?? []).map { att in
            RecordingAttendee(name: att.name, email: att.email, status: att.status)
        }

        let detected = DetectedCall(
            id: UUID().uuidString,
            appName: runningApp.displayName,
            bundleId: runningApp.bundleId,
            calendarEventId: eventId,
            suggestedTitle: suggestedTitle,
            attendees: attendees,
            detectedAt: now
        )

        promptedAtByKey[dedupKey] = now
        activeCall = detected
        onPrompt?(detected)
    }

    private func fetchNearbyCalendarEvent(client: APIClient, now: Date) async -> CalendarEvent? {
        let windowStart = now.addingTimeInterval(-Self.calendarWindowSeconds)
        let windowEnd = now.addingTimeInterval(Self.calendarWindowSeconds)
        let startISO = CalendarLogic.isoString(from: windowStart)
        let endISO = CalendarLogic.isoString(from: windowEnd)

        do {
            let res = try await client.send(
                CalendarAPI.listEvents(start: startISO, end: endISO, limit: 10)
            )
            // Prefer non-all-day, non-cancelled events closest to now.
            let candidates = res.events.filter { event in
                !event.allDay && event.status.lowercased() != "cancelled"
            }
            return candidates.min { lhs, rhs in
                let lt = APIDate.parse(lhs.startAt)?.timeIntervalSince(now) ?? .greatestFiniteMagnitude
                let rt = APIDate.parse(rhs.startAt)?.timeIntervalSince(now) ?? .greatestFiniteMagnitude
                return abs(lt) < abs(rt)
            }
        } catch {
            return nil
        }
    }

    private func pruneExpiredDedupEntries(now: Date) {
        promptedAtByKey = promptedAtByKey.filter { _, timestamp in
            now.timeIntervalSince(timestamp) < Self.dedupWindowSeconds
        }
    }

    private static func detectRunningMeetingApp() -> (bundleId: String, displayName: String)? {
        let runningBundleIds = Set(
            NSWorkspace.shared.runningApplications.compactMap(\.bundleIdentifier)
        )
        for app in meetingApps where runningBundleIds.contains(app.bundleId) {
            return app
        }
        return nil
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
