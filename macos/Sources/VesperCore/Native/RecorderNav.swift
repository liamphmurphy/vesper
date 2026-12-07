import Foundation
import VesperClient

/// Pure `NavModel` builder and `NativeCommand` parser for the Local Meeting Recorder (`/recorder`).
public enum RecorderNav: Sendable {
    public static let navId = "recorder"
    public static let searchId = "recorder.search"
    public static let toggleRecordActionId = "recorder.toggle_record"
    public static let refreshActionId = "recorder.refresh"
    public static let deleteRecordingMenuId = "recorder.delete"

    public static let newRecordingItemId = "recorder.new"
    public static let recordingPrefix = "rec:"
    public static let hitPrefix = "hit:"

    public enum Action: Sendable, Equatable {
        case toggleRecord
        case refresh
        case openCapture
        case selectRecording(id: String)
        case selectSearchHit(recordingId: String, segmentId: String?)
        case deleteRecording(id: String)
        case search(String)
    }

    public static func navModel(
        recordings: [MeetingRecording],
        selectedId: String?,
        isRecording: Bool,
        savingRecording: Bool = false,
        elapsedMs: Int64 = 0,
        search: String = "",
        searchHits: [RecordingSearchHit] = [],
        searching: Bool = false,
        loading: Bool = false
    ) -> NavModel {
        let trimmed = search.trimmingCharacters(in: .whitespacesAndNewlines)
        let isSearching = !trimmed.isEmpty

        let captureRow = NavItem(
            id: newRecordingItemId,
            title: isRecording ? "Live Recording" : "New Recording",
            subtitle: isRecording ? "Transcribing on-device\u{2026}" : "Mic & bot-free system audio",
            icon: isRecording ? "record" : "mic",
            badge: isRecording ? NavBadge(text: "REC", tone: .danger) : nil,
            status: isRecording ? .danger : nil,
            trailing: isRecording ? RecordingsLogic.formatDuration(ms: elapsedMs) : nil
        )

        var sections: [NavSection] = [
            NavSection(
                id: "capture",
                title: "Capture",
                items: [captureRow]
            ),
        ]

        if isSearching {
            let hitItems: [NavItem] = searchHits.map { hit in
                let segId = hit.segment?.id ?? ""
                return NavItem(
                    id: "\(hitPrefix)\(hit.recordingId)|\(segId)",
                    title: hit.title.isEmpty ? "Untitled Recording" : hit.title,
                    subtitle: hit.snippet.isEmpty ? nil : hit.snippet,
                    icon: "search",
                    trailing: hit.segment.map { RecordingsLogic.formatTimestamp(ms: $0.startMs) }
                )
            }
            sections.append(
                NavSection(
                    id: "matches",
                    title: "Transcript Matches",
                    items: hitItems,
                    badge: hitItems.isEmpty ? nil : NavBadge(text: "\(hitItems.count)"),
                    emptyText: searching ? "Searching transcripts\u{2026}" : "No transcript matches."
                )
            )
        } else {
            let recItems: [NavItem] = recordings.map { rec in
                var parts: [String] = []
                if !rec.startedAt.isEmpty {
                    parts.append(APIDate.timeline(rec.startedAt))
                }
                if rec.hasSystemAudio {
                    parts.append("System")
                }
                if !rec.segments.isEmpty {
                    parts.append("\(rec.segments.count) seg")
                }
                return NavItem(
                    id: "\(recordingPrefix)\(rec.id)",
                    title: rec.title.isEmpty ? "Untitled Recording" : rec.title,
                    subtitle: parts.isEmpty ? nil : parts.joined(separator: " \u{00B7} "),
                    icon: iconName(for: rec.parsedSourceKind),
                    status: rec.knowledgePagePath.isEmpty ? nil : .done,
                    trailing: RecordingsLogic.formatDuration(ms: rec.durationMs),
                    contextMenu: [
                        MenuItem(id: deleteRecordingMenuId, label: "Delete Recording", icon: "trash", destructive: true),
                    ]
                )
            }
            sections.append(
                NavSection(
                    id: "recordings",
                    title: "Recordings",
                    items: recItems,
                    badge: recItems.isEmpty ? nil : NavBadge(text: "\(recItems.count)"),
                    emptyText: loading && recordings.isEmpty ? "Loading\u{2026}" : "No recordings yet."
                )
            )
        }

        let navSelectedId: String? = shNavRecorderSelectedId(
            isRecording: isRecording,
            selectedId: selectedId,
            isSearching: isSearching
        )

        return NavModel(
            id: navId,
            title: "Recorder",
            actions: [
                NavAction(id: refreshActionId, label: "Refresh", icon: "refresh"),
                NavAction(
                    id: toggleRecordActionId,
                    label: isRecording ? "Stop" : "Record",
                    icon: isRecording ? "stop" : "record",
                    accent: true,
                    disabled: savingRecording,
                    showsLabel: true
                ),
            ],
            search: NavSearch(id: searchId, placeholder: "Search transcripts\u{2026}", value: search),
            sections: sections,
            selectedId: navSelectedId
        )
    }

    private static func iconName(for kind: RecordingSourceKind) -> String {
        shNavRecorderSourceIcon(kind: kind.rawValue)
    }

    public static func action(for command: NativeCommand) -> Action? {
        guard let raw = shNavRecorderRouteCommand(cmd: command.shNavInput) else { return nil }
        switch raw {
        case .toggleRecord: return .toggleRecord
        case .refresh: return .refresh
        case .openCapture: return .openCapture
        case .selectRecording(let id): return .selectRecording(id: id)
        case .selectSearchHit(let recordingId, let segmentId):
            return .selectSearchHit(recordingId: recordingId, segmentId: segmentId)
        case .deleteRecording(let id): return .deleteRecording(id: id)
        case .search(let value): return .search(value)
        }
    }
}
