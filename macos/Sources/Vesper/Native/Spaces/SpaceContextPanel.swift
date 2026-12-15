import SwiftUI
import VesperCore

/// The Space hub's one right-hand Context panel: what every chat in the space starts with, as
/// collapsible sections (instructions, repository, memory and its pending proposals, Knowledge,
/// sources, personas, connectors, browser tabs, Coordinator budget).
struct SpaceContextPanel: View {
    static let width: CGFloat = 320

    let spaceId: String
    @Binding var requestedSection: String?
    let onEditSpace: () -> Void
    let onManageSources: () -> Void
    let onClose: () -> Void

    @Environment(\.vesperTheme) private var theme

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .top, spacing: 8) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Context")
                        .font(.system(size: theme.pointSize(.heading), weight: .semibold))
                        .foregroundStyle(p.text)
                        .accessibilityAddTraits(.isHeader)
                    Text("Shared by chats in this space")
                        .font(.system(size: theme.pointSize(.small) - 0.5))
                        .foregroundStyle(p.tertiaryText)
                }
                Spacer(minLength: 4)
                Button(action: onEditSpace) {
                    Image(systemName: "slider.horizontal.3").frame(width: 22, height: 22)
                }
                .buttonStyle(.plain)
                .foregroundStyle(p.secondaryText)
                .help("Edit space")
                .accessibilityLabel("Edit space")
                Button(action: onClose) {
                    Image(systemName: "xmark")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(p.secondaryText)
                        .frame(width: 22, height: 22)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("Hide Context")
                .accessibilityLabel("Hide Context panel")
            }
            .padding(.horizontal, 14)
            .padding(.top, 14)
            .padding(.bottom, 8)

            Divider()

            SpaceContextInspectorView(
                spaceId: spaceId,
                tabId: "context",
                onEditSpace: onEditSpace,
                onManageSources: onManageSources,
                layout: .panel,
                requestedSection: $requestedSection
            )
            .id("space-context-panel:\(spaceId)")

            Divider()

            Text("\u{2325}\u{2318}0 hides this panel")
                .font(.system(size: theme.pointSize(.micro) + 0.5))
                .foregroundStyle(p.tertiaryText)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 14)
                .padding(.vertical, 8)
        }
        .frame(width: Self.width)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.background))
    }
}
