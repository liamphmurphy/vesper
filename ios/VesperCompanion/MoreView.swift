import SwiftUI
import VesperCore

/// Everything that doesn't earn a tab, opened from Home's avatar button: Background Tasks, Learn
/// (unless the workspace turned it off), Capture and the server connection. The router owns the
/// sheet's stack so links (Tasks) can deep-open it.
struct MoreView: View {
    let connection: CompanionConnectionManager
    @Binding var path: [MoreRoute]

    @Environment(\.dismiss) private var dismiss
    /// The workspace's optional features; `nil` until the server answers, which hides nothing.
    @State private var features: API.WorkspaceFeatures?

    var body: some View {
        let summary = CompanionConnectionBannerLogic.summary(
            for: connection.state,
            hostName: connection.pairedHost?.hostName
        )

        NavigationStack(path: $path) {
            List {
                Section {
                    NavigationLink(value: MoreRoute.wisps) {
                        Label("Background Tasks", systemImage: "sparkles")
                    }
                    if CompanionFeatures.isOn(.learning, in: features) {
                        NavigationLink(value: MoreRoute.learn) {
                            Label("Learn", systemImage: "rectangle.stack.badge.play")
                        }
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
                            Label("Server Connection", systemImage: "server.rack")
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
                                    .background(Dusk.caution, in: Capsule())
                                    .foregroundStyle(Dusk.human)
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
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
            .duskScreen()
            .moreRouteDestinations(connection: connection)
            .task { await loadFeatures() }
        }
    }

    /// Shows what was last cached, then what the server says now. A failed request keeps the last
    /// answer rather than hiding or showing anything new.
    private func loadFeatures() async {
        let store = connection.queryStore
        if features == nil { features = store.entry(CompanionFeatures.request).data }
        if let fresh = await store.refetch(CompanionFeatures.request).data { features = fresh }
    }

    private func statusColor(_ tone: CompanionConnectionBannerLogic.StatusTone) -> Color {
        switch tone {
        case .connectedLAN: return Dusk.done
        case .connectedTailscale: return Dusk.accent
        case .connectedServer: return Dusk.violet
        case .connecting: return Dusk.human
        case .offline: return Dusk.soft
        }
    }
}

extension View {
    /// The screens a `MoreRoute` opens, shared by the More sheet and the Spaces tab.
    func moreRouteDestinations(connection: CompanionConnectionManager) -> some View {
        navigationDestination(for: MoreRoute.self) { route in
            switch route {
            case .wisps:
                WispsView(connection: connection)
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
    }
}
