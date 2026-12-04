import SwiftUI
import VesperCore

extension InboxItem: @retroactive Identifiable {}

/// An inbox item in the Needs You list: its ticket, kind, title and summary. Approving, replying
/// and opening happen on the item's detail screen.
struct InboxItemRow: View {
    let item: InboxItem
    var spaceName: String? = nil

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                NeedsYouPill(text: InboxLogic.kind(item.kind).label, tint: tint)
                if let spaceName, !spaceName.isEmpty {
                    NeedsYouPill(text: spaceName, tint: .secondary)
                } else if let spaceId = item.spaceId, !spaceId.isEmpty {
                    NeedsYouPill(text: "Space", tint: .secondary)
                }
                if let key = item.ticketKey, !key.isEmpty {
                    Text(key)
                        .font(.caption.monospaced().weight(.semibold))
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Text(APIDate.waited(item.createdAt))
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            }
            Text(item.title)
                .font(.body.weight(.medium))
                .lineLimit(2)
            if let summary = item.summary, !summary.isEmpty {
                Text(summary)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
            }
        }
        .padding(.vertical, 2)
    }

    private var tint: Color {
        switch InboxLogic.kind(item.kind).tone {
        case .human: .orange
        case .blocked: .red
        case .info: .accentColor
        }
    }
}
