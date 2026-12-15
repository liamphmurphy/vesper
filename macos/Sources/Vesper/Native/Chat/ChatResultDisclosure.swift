import SwiftUI
import VesperCore

/// A single disclosure target, with an optional independent action (e.g. Quick Look).
struct ChatResultDisclosure<Details: View>: View {
    @Environment(\.vesperTheme) private var theme
    @State private var expanded = false

    let icon: String
    let title: String
    var subtitle: String? = nil
    var subtitleColor: Color? = nil
    var trailing: String? = nil
    var tint: Color? = nil
    var trailingColor: Color? = nil
    var preview: (() -> Void)? = nil
    @ViewBuilder let details: () -> Details

    var body: some View {
        let p = theme.palette
        let border = theme.swiftUIColor("border-subtle", fallback: p.border)
        let shape = RoundedRectangle(cornerRadius: 10)
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                Button {
                    expanded.toggle()
                } label: {
                    HStack(spacing: 8) {
                        Image(systemName: icon)
                            .foregroundStyle(tint ?? p.secondaryText)
                            .accessibilityHidden(true)
                        Text(title)
                            .fontWeight(.semibold)
                            .foregroundStyle(p.text)
                            .lineLimit(1)
                        if let subtitle, !subtitle.isEmpty {
                            Divider().frame(height: 16).accessibilityHidden(true)
                            Text(subtitle)
                                .foregroundStyle(subtitleColor ?? p.secondaryText)
                                .lineLimit(1)
                                .truncationMode(.middle)
                                .layoutPriority(-1)
                        }
                        Spacer(minLength: 0)
                        if let trailing {
                            Text(trailing)
                                .foregroundStyle(trailingColor ?? p.secondaryText)
                                .lineLimit(1)
                        }
                        Image(systemName: expanded ? "chevron.down" : "chevron.right")
                            .imageScale(.small)
                            .foregroundStyle(trailingColor ?? p.tertiaryText)
                            .accessibilityHidden(true)
                    }
                    .frame(minHeight: 44)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityValue(expanded ? "Expanded" : "Collapsed")
                if let preview {
                    Button("Preview", action: preview)
                        .buttonStyle(.plain)
                        .foregroundStyle(p.accent)
                        .help("Preview files in Quick Look")
                }
            }
            .font(.system(size: theme.pointSize(.small)))
            .padding(.horizontal, 12)
            if expanded {
                Rectangle().fill(border).frame(height: 1).accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 8) {
                    details()
                }
                .padding(10)
            }
        }
        .background(p.surface, in: shape)
        .overlay(shape.strokeBorder(border).allowsHitTesting(false))
    }
}
