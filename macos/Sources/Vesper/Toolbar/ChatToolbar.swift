import AppKit
import SwiftUI

/// Each tab owns a separate slot. A late teardown from the previous chat must
/// never clear a replacement that SwiftUI has already mounted.
@MainActor
@Observable
final class ChatToolbarSlot {
    private(set) var view: NSView?

    func install(_ host: NSView) {
        guard view !== host else { return }
        view = host
    }

    func remove(_ host: NSView) {
        if view === host { view = nil }
    }
}

/// Keep the same hosting view through streaming updates and inline edits.
/// Only the zero-height anchor participates in the transcript's layout.
struct ChatToolbarAnchor<Content: View>: View {
    @Environment(ChatToolbarSlot.self) private var slot: ChatToolbarSlot?
    @ViewBuilder let content: () -> Content

    var body: some View {
        if let slot {
            Publisher(slot: slot, content: content())
                .frame(width: 0, height: 0)
                .accessibilityHidden(true)
        } else {
            content().frame(height: 32)
        }
    }

    private struct Publisher: NSViewRepresentable {
        let slot: ChatToolbarSlot
        let content: Content

        @MainActor
        final class Coordinator {
            let slot: ChatToolbarSlot
            let host: NSHostingView<Content>

            init(slot: ChatToolbarSlot, content: Content) {
                self.slot = slot
                host = NSHostingView(rootView: content)
                host.sizingOptions = []
                host.translatesAutoresizingMaskIntoConstraints = false
                let preferred = host.widthAnchor.constraint(equalToConstant: 800)
                preferred.priority = .defaultLow
                NSLayoutConstraint.activate([
                    preferred,
                    host.heightAnchor.constraint(equalToConstant: 32),
                    host.widthAnchor.constraint(greaterThanOrEqualToConstant: 280),
                    host.widthAnchor.constraint(lessThanOrEqualToConstant: 1600),
                ])
            }
        }

        func makeCoordinator() -> Coordinator { Coordinator(slot: slot, content: content) }

        func makeNSView(context: Context) -> NSView {
            slot.install(context.coordinator.host)
            return NSView()
        }

        func updateNSView(_ nsView: NSView, context: Context) {
            context.coordinator.host.rootView = content
        }

        static func dismantleNSView(_ nsView: NSView, coordinator: Coordinator) {
            coordinator.slot.remove(coordinator.host)
        }
    }
}
