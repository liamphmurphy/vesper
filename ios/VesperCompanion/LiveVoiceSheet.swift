import SwiftUI
import VesperCore

/// Placeholder; replaced by full-duplex live voice for a chat.
struct LiveVoiceSheet: View {
    let connection: CompanionConnectionManager
    let chatId: String
    let personaName: String

    var body: some View {
        ContentUnavailableView("Live Voice", systemImage: "waveform")
    }
}
