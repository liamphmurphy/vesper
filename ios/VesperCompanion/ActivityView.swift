import SwiftUI
import VesperCore

/// Placeholder; replaced by the Activity screen.
struct ActivityView: View {
    let connection: CompanionConnectionManager

    var body: some View {
        ContentUnavailableView("Activity", systemImage: "waveform.path.ecg")
    }
}
