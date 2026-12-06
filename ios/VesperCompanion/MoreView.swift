import SwiftUI
import VesperCore

/// Everything that doesn't earn a tab: Spaces, Learn, Library, Capture and the Mac connection.
struct MoreView: View {
    let connection: CompanionConnectionManager

    var body: some View {
        NavigationStack {
            List {
                Section {
                    NavigationLink {
                        SpacesView(connection: connection)
                    } label: {
                        Label("Spaces", systemImage: "square.stack.3d.up")
                    }
                    NavigationLink {
                        LearnView(connection: connection)
                    } label: {
                        Label("Learn", systemImage: "rectangle.stack.badge.play")
                    }
                    NavigationLink {
                        LibraryView(connection: connection)
                    } label: {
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
                    NavigationLink {
                        CompanionSettingsView(connection: connection)
                    } label: {
                        Label("Mac Connection", systemImage: "desktopcomputer")
                    }
                    NavigationLink {
                        DiagnosticsView()
                    } label: {
                        Label("Diagnostics", systemImage: "stethoscope")
                    }
                }
            }
            .navigationTitle("More")
        }
    }
}
