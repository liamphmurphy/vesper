import SwiftUI
import VesperCore

/// Placeholder until the unified Needs You screen lands: the existing Inbox.
struct NeedsYouView: View {
    let connection: CompanionConnectionManager
    @Binding var badgeCount: Int

    var body: some View {
        InboxView(connection: connection, badgeCount: $badgeCount)
    }
}
