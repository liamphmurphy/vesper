import AppKit
import SwiftUI
import VesperCore

/// A rail item's menu (PR review requests, etc.) as a popover that flies out to the left of the
/// rail with the system animation, like the Needs-you popover, instead of a plain menu.
@MainActor
final class RailMenuPopover: NSObject, NSPopoverDelegate {
    private static let popoverWidth: CGFloat = 280
    private static let maxPopoverHeight: CGFloat = 468

    private let popover = NSPopover()
    private var hostController: NSHostingController<ThemedRailMenuRoot>?
    private(set) var itemId: String?

    override init() {
        super.init()
        popover.behavior = .transient
        popover.animates = true
        popover.delegate = self
    }

    var isShown: Bool { popover.isShown }

    func close() { popover.performClose(nil) }

    /// Shows `item`'s menu beside `button`; `choose` gets the picked entry's id.
    /// Reuses one `NSHostingController` and pre-computes `popover.contentSize` upfront so frame 0
    /// of the flyout animation does not stall on hosting-controller creation or double layout.
    func show(
        _ item: RailItem,
        relativeTo button: NSView,
        theme: ThemeTokens = ThemeTokens(mode: .dark),
        choose: @escaping (String) -> Void
    ) {
        itemId = item.id
        let view = ThemedRailMenuRoot(
            theme: theme,
            content: RailMenuView(title: item.label, items: item.menu ?? []) { [weak self] id in
                self?.popover.performClose(nil)
                choose(id)
            }
        )
        let host: NSHostingController<ThemedRailMenuRoot>
        if let existing = hostController {
            existing.rootView = view
            host = existing
        } else {
            let created = NSHostingController(rootView: view)
            created.sizingOptions = []
            hostController = created
            popover.contentViewController = created
            host = created
        }
        let fitted = host.sizeThatFits(in: CGSize(width: Self.popoverWidth, height: Self.maxPopoverHeight))
        popover.contentSize = NSSize(
            width: Self.popoverWidth,
            height: min(Self.maxPopoverHeight, max(64, ceil(fitted.height)))
        )
        popover.show(relativeTo: button.bounds, of: button, preferredEdge: .minX)
    }

    func popoverDidClose(_ notification: Notification) { itemId = nil }
}

private struct ThemedRailMenuRoot: View {
    let theme: ThemeTokens
    let content: RailMenuView

    var body: some View {
        content.environment(\.vesperTheme, theme)
    }
}

private struct RailMenuView: View {
    let title: String
    let items: [MenuItem]
    let choose: (String) -> Void
    @Environment(\.vesperTheme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(title)
                .font(.headline)
                .foregroundStyle(theme.palette.text)
                .padding(.horizontal, 14)
                .padding(.top, 12)
                .padding(.bottom, 6)
            ScrollView {
                VStack(alignment: .leading, spacing: 1) {
                    ForEach(items) { item in entry(item, indent: 0) }
                }
                .padding(.horizontal, 6)
                .padding(.bottom, 8)
            }
            .frame(maxHeight: 420)
        }
        .frame(width: 280)
    }

    @ViewBuilder private func entry(_ item: MenuItem, indent: CGFloat) -> some View {
        if item.separator == true {
            Divider().padding(.vertical, 4).padding(.horizontal, 8)
        } else if let children = item.children, !children.isEmpty {
            Text(item.label ?? "").font(.caption.weight(.semibold)).foregroundStyle(theme.palette.secondaryText)
                .padding(.horizontal, 8 + indent).padding(.top, 6).padding(.bottom, 2)
            ForEach(children) { child in AnyView(entry(child, indent: indent + 8)) }
        } else {
            MenuRow(item: item, indent: indent) { choose(item.id) }
        }
    }
}

private struct MenuRow: View {
    let item: MenuItem
    let indent: CGFloat
    let action: () -> Void
    @Environment(\.vesperTheme) private var theme
    @State private var hovering = false

    private var enabled: Bool { item.disabled != true }

    var body: some View {
        let p = theme.palette
        Button(action: action) {
            HStack(spacing: 8) {
                if item.checked == true {
                    Image(systemName: "checkmark").font(.system(size: 10, weight: .semibold)).frame(width: 14)
                } else if let icon = item.icon {
                    Image(systemName: SidebarIcons.symbolName(icon)).frame(width: 14)
                } else {
                    Color.clear.frame(width: 14, height: 1)
                }
                Text(item.label ?? "").lineLimit(2).frame(maxWidth: .infinity, alignment: .leading)
                if let shortcut = item.shortcut {
                    Text(shortcut)
                        .foregroundStyle(hovering && enabled ? theme.swiftUIColor("text-on-accent", fallback: .white).opacity(0.85) : p.secondaryText)
                }
            }
            .font(.system(size: 13))
            .foregroundStyle(foreground)
            .padding(.vertical, 5)
            .padding(.leading, 8 + indent)
            .padding(.trailing, 8)
            .contentShape(Rectangle())
            .background(RoundedRectangle(cornerRadius: 5).fill(hovering && enabled ? p.accent : .clear))
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .onHover { hovering = $0 }
    }

    private var foreground: Color {
        if !enabled { return theme.palette.secondaryText }
        if hovering { return theme.swiftUIColor("text-on-accent", fallback: .white) }
        return item.destructive == true ? theme.swiftUIColor("pill-blocked-fg", fallback: .red) : theme.palette.text
    }
}

/// One usage reading, like the web bubble's row: heading and big value, a bar, meta and sub lines.
struct UsageRowView: View {
    let row: RailUsage
    @Environment(\.vesperTheme) private var theme

    private var tint: Color {
        switch row.tone ?? .normal {
        case .normal: theme.palette.accent
        case .warn: theme.swiftUIColor("state-progress", fallback: .orange)
        case .limited: theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        }
    }
    private var emphasis: Color? { row.tone == nil || row.tone == .normal ? nil : tint }

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Text(row.title).font(.system(size: 12, weight: .medium)).foregroundStyle(p.text)
                Spacer(minLength: 0)
                if let value = row.value {
                    Text(value).font(.system(size: 18)).tracking(-0.6).foregroundStyle(emphasis ?? p.text)
                }
            }
            UsageTrack(fraction: row.unavailable == true ? nil : row.fraction, tint: tint)
                .frame(height: 4).padding(.top, 7).padding(.bottom, 8)
            if let meta = row.meta, let left = meta.first {
                HStack(spacing: 5) {
                    Text(left)
                    Spacer(minLength: 0)
                    if meta.count > 1 { Text(meta[1]) }
                }
                .font(.system(size: 10)).foregroundStyle(p.secondaryText)
            }
            if let sub = row.sub, !sub.isEmpty {
                Text(sub).font(.system(size: 11)).foregroundStyle(row.tone == .limited ? theme.swiftUIColor("pill-blocked-fg", fallback: .red) : p.tertiaryText)
                    .fixedSize(horizontal: false, vertical: true).padding(.top, 5)
            }
            if let note = row.footnote, !note.isEmpty {
                Text(note).font(.system(size: 11)).foregroundStyle(p.secondaryText).padding(.top, 6)
            }
        }
        .accessibilityElement(children: .combine)
    }
}

/// The bar: a rounded track with a tinted fill; with no fraction, the web's striped "unavailable" look.
private struct UsageTrack: View {
    let fraction: Double?
    let tint: Color
    @Environment(\.vesperTheme) private var theme

    var body: some View {
        let p = theme.palette
        GeometryReader { geo in
            ZStack(alignment: .leading) {
                if let fraction {
                    Capsule().fill(p.text.opacity(0.12))
                    Capsule().fill(tint).frame(width: geo.size.width * min(max(fraction, 0), 1))
                } else {
                    Canvas { ctx, size in
                        var x = 0.0
                        while x < size.width {
                            ctx.fill(Path(CGRect(x: x, y: 0, width: 2, height: size.height)), with: .color(p.tertiaryText))
                            x += 7
                        }
                    }
                }
            }
            .clipShape(Capsule())
        }
    }
}
