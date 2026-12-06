import SwiftUI
import VesperCore

/// Everything that doesn't earn a tab: Spaces, Learn, Library, Capture and the Mac connection.
struct MoreView: View {
    let connection: CompanionConnectionManager

    @State private var path: [MoreRoute] = []

    var body: some View {
        let summary = CompanionConnectionBannerLogic.summary(
            for: connection.state,
            hostName: connection.pairedHost?.hostName
        )

        NavigationStack(path: $path) {
            List {
                Section {
                    NavigationLink(value: MoreRoute.calendar) {
                        Label("Calendar & Reminders", systemImage: "calendar")
                    }
                    NavigationLink(value: MoreRoute.maps) {
                        Label("Map & Places", systemImage: "map")
                    }
                    NavigationLink(value: MoreRoute.spaces) {
                        Label("Spaces", systemImage: "square.stack.3d.up")
                    }
                    NavigationLink(value: MoreRoute.learn) {
                        Label("Learn", systemImage: "rectangle.stack.badge.play")
                    }
                    NavigationLink(value: MoreRoute.library) {
                        Label("Library", systemImage: "photo.on.rectangle.angled")
                    }
                }
                Section {
                    Button {
                        AppRouter.shared.voiceTriageRequest = VoiceTriageRequest()
                    } label: {
                        Label("Quick Talk Voice Triage", systemImage: "waveform.and.mic")
                    }
                    Button {
                        AppRouter.shared.captureRequest = CaptureRequest()
                    } label: {
                        Label("Quick Capture", systemImage: "plus.square.on.square")
                    }
                }
                Section {
                    NavigationLink(value: MoreRoute.connection) {
                        HStack {
                            Label("Mac Connection", systemImage: "desktopcomputer")
                            Spacer()
                            HStack(spacing: 5) {
                                Circle()
                                    .fill(statusColor(summary.tone))
                                    .frame(width: 7, height: 7)
                                Text(summary.label)
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                            }
                        }
                    }
                    NavigationLink(value: MoreRoute.offlineQueue) {
                        HStack {
                            Label("Offline Sync Queue", systemImage: "arrow.triangle.2.circlepath.circle")
                            Spacer()
                            if connection.offlineQueue.pendingCount > 0 {
                                Text("\(connection.offlineQueue.pendingCount)")
                                    .font(.caption.weight(.semibold).monospacedDigit())
                                    .padding(.horizontal, 8)
                                    .padding(.vertical, 2)
                                    .background(Color.orange.opacity(0.18), in: Capsule())
                                    .foregroundStyle(.orange)
                            } else {
                                Text("Synced")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                        }
                    }
                    NavigationLink(value: MoreRoute.diagnostics) {
                        Label("Diagnostics", systemImage: "stethoscope")
                    }
                }
            }
            .navigationTitle("More")
            .navigationDestination(for: MoreRoute.self) { route in
                switch route {
                case .calendar:
                    CalendarView(connection: connection)
                case .maps:
                    MapPlacesView(connection: connection)
                case .spaces:
                    SpacesView(connection: connection)
                case .space(let spaceId):
                    SpaceDetailView(connection: connection, spaceId: spaceId, initialSpace: nil)
                case .learn:
                    LearnView(connection: connection)
                case .library:
                    LibraryView(connection: connection)
                case .connection:
                    CompanionSettingsView(connection: connection)
                case .offlineQueue:
                    OfflineQueueView(connection: connection)
                case .diagnostics:
                    DiagnosticsView()
                }
            }
            .onChange(of: AppRouter.shared.pendingMorePath, initial: true) { _, nextPath in
                guard let nextPath else { return }
                path = nextPath
                AppRouter.shared.pendingMorePath = nil
            }
        }
    }

    private func statusColor(_ tone: CompanionConnectionBannerLogic.StatusTone) -> Color {
        switch tone {
        case .connectedLAN: return .green
        case .connectedTailscale: return .blue
        case .connecting: return .orange
        case .offline: return .secondary
        }
    }
}
