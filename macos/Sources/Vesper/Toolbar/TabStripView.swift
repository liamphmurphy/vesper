import AppKit
import SwiftUI
import UniformTypeIdentifiers
import VesperCore

/// What the tab strip can ask of its window.
struct TabStripActions {
    var select: (WebContentController) -> Void
    var close: (WebContentController) -> Void
    var newTab: () -> Void
    var closeOthers: (WebContentController) -> Void
    var closeToTheRight: (WebContentController) -> Void
    var moveToNewWindow: (WebContentController) -> Void
    var duplicate: (WebContentController) -> Void
    var reopenClosed: () -> Void
    var canReopen: () -> Bool
    var move: (_ from: Int, _ to: Int) -> Void
    var splitRight: ((WebContentController) -> Void)? = nil
    var splitDown: ((WebContentController) -> Void)? = nil
}

/// Tabs grow up to their preferred width, then leave the rest of the bar free for dragging.
struct TabStripView: View {
    let model: TabsModel
    let actions: TabStripActions
    let compact: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.vesperTheme) private var theme
    @State private var dragging: ObjectIdentifier?
    @State private var overflow = TabStripLogic.Overflow()

    private static let spacing: CGFloat = 2
    private static let addWidth: CGFloat = 28
    private static let addSpacing: CGFloat = 4

    private static func preferredWidth(compact: Bool) -> CGFloat { compact ? 180 : 220 }

    static func tabWidth(available: CGFloat, count: Int, compact: Bool = false) -> CGFloat {
        let preferred = preferredWidth(compact: compact)
        guard count > 0 else { return preferred }
        let fit = (available - spacing * CGFloat(count - 1)) / CGFloat(count)
        return min(preferred, max(110, fit))
    }

    static func stripWidth(count: Int, compact: Bool) -> CGFloat {
        let preferred = preferredWidth(compact: compact)
        return preferred * CGFloat(count) + spacing * CGFloat(max(0, count - 1)) + addSpacing + addWidth
    }

    static func activityColor(for status: TabActivityStatus, theme: ThemeTokens) -> Color {
        switch status {
        case .running: theme.palette.accent
        case .needsAttention: theme.swiftUIColor("state-progress", fallback: .orange)
        case .unread: theme.swiftUIColor("state-human", fallback: .purple)
        }
    }

    var body: some View {
        let tabs = model.list.items
        HStack(spacing: Self.addSpacing) {
            if model.showsTabStrip {
                GeometryReader { geo in
                    let width = Self.tabWidth(available: geo.size.width, count: tabs.count, compact: compact)
                    ScrollViewReader { proxy in
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: Self.spacing) {
                                ForEach(tabs) { tab in
                                    TabCell(tab: tab, active: model.list.active === tab, actions: actions)
                                        .frame(width: width)
                                        .id(tab.id)
                                        .onDrag {
                                            dragging = tab.id
                                            return NSItemProvider(object: "vesper-tab" as NSString)
                                        }
                                        .onDrop(of: [.text], delegate: TabDropDelegate(
                                            tab: tab, model: model, dragging: $dragging, move: actions.move
                                        ))
                                }
                            }
                        }
                        .onScrollGeometryChange(for: TabStripLogic.Overflow.self) { scrollGeo in
                            shNavTabStripOverflow(
                                contentWidth: scrollGeo.contentSize.width,
                                containerWidth: scrollGeo.containerSize.width,
                                contentOffsetX: scrollGeo.contentOffset.x
                            )
                        } action: { _, next in
                            if overflow != next { overflow = next }
                        }
                        .mask { edgeFadeMask(overflow: overflow, width: geo.size.width) }
                        .onChange(of: model.list.active?.id, initial: true) { _, id in
                            if let id {
                                withAnimation(reduceMotion ? nil : .easeOut(duration: 0.15)) { proxy.scrollTo(id) }
                            }
                        }
                        .onChange(of: geo.size.width) { _, _ in
                            if let id = model.list.active?.id { proxy.scrollTo(id) }
                        }
                    }
                }
            } else if let tab = model.list.active {
                Text(tab.displayTitle).lineLimit(1).foregroundStyle(theme.palette.text)
            }

            Button(action: actions.newTab) {
                Image(systemName: "plus")
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(theme.palette.secondaryText)
                    .frame(width: Self.addWidth, height: 30)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .hoverTooltip("New Tab", hint: "⌘T", highlightHover: true, cornerRadius: 6)
        }
        .frame(height: 30)
        .frame(maxWidth: Self.stripWidth(count: model.showsTabStrip ? tabs.count : 1, compact: compact), alignment: .leading)
    }

    private func edgeFadeMask(overflow: TabStripLogic.Overflow, width: CGFloat) -> some View {
        let fadeFrac = min(0.18, 18 / max(1, width))
        return LinearGradient(
            stops: [
                .init(color: overflow.leading ? .clear : .black, location: 0),
                .init(color: .black, location: overflow.leading ? fadeFrac : 0),
                .init(color: .black, location: overflow.trailing ? (1 - fadeFrac) : 1),
                .init(color: overflow.trailing ? .clear : .black, location: 1),
            ],
            startPoint: .leading,
            endPoint: .trailing
        )
    }
}

private struct TabCell: View {
    let tab: WebContentController
    let active: Bool
    let actions: TabStripActions
    @Environment(\.vesperTheme) private var theme
    @Environment(\.colorSchemeContrast) private var contrast
    @State private var hovering = false

    private var iconName: String {
        guard tab.kind == .vesper else { return "globe" }
        guard let area = tab.state.currentArea else { return "bubble.left" }
        let areas = ShellState.fallbackShell.areas
        if let icon = areas.first(where: { $0.id == area })?.icon { return SidebarIcons.symbolName(icon) }
        return area == .apps ? "square.grid.2x2" : "bubble.left"
    }

    private var displayedActivity: TabActivityStatus? {
        let activity = tab.state.tabActivity
        if activity == .unread && active { return nil }
        return activity
    }

    var body: some View {
        let p = theme.palette
        let activity = displayedActivity
        let tooltipText = TabStripLogic.tooltip(
            title: tab.displayTitle,
            activity: tab.state.tabActivity,
            isActive: active
        )
        HStack(spacing: 0) {
            Button { actions.select(tab) } label: {
                HStack(spacing: 6) {
                    Image(systemName: iconName)
                        .font(.system(size: 11))
                        .foregroundStyle(active ? p.text : p.secondaryText)
                        .frame(width: 14, height: 14)
                        .overlay(alignment: .topTrailing) {
                            if let activity {
                                TabActivityDot(status: activity)
                                    .offset(x: 3, y: -2)
                            }
                        }
                    VStack(alignment: .leading, spacing: 0) {
                        Text(tab.displayTitle)
                            .font(.system(size: 12, weight: active || activity == .unread ? .medium : .regular))
                            .foregroundStyle(active || activity == .unread ? p.text : p.secondaryText)
                        if let subtitle = tab.state.subtitle, !subtitle.isEmpty {
                            Text(subtitle).font(.system(size: 10)).foregroundStyle(p.secondaryText)
                        }
                    }
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .padding(.leading, 10)
                .frame(height: 30)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .hoverTooltip(tooltipText)
            .accessibilityAddTraits(active ? .isSelected : [])

            Button { actions.close(tab) } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(p.secondaryText)
                    .opacity(active || hovering ? 1 : 0)
                    .frame(width: 24, height: 26)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .padding(.trailing, 4)
            .help("Close Tab")
            .accessibilityLabel("Close \(tab.displayTitle)")
        }
        .background {
            RoundedRectangle(cornerRadius: 6)
                .fill(active ? p.text.opacity(0.08) : hovering ? p.hover : .clear)
                .overlay {
                    if active && contrast == .increased {
                        RoundedRectangle(cornerRadius: 6).strokeBorder(p.secondaryText)
                    }
                }
        }
        .contentShape(Rectangle())
        .onHover { hovering = $0 }
        .overlay(MiddleClickCatcher { actions.close(tab) })
        .contextMenu {
            Button("Close Tab") { actions.close(tab) }
            Button("Close Other Tabs") { actions.closeOthers(tab) }
            Button("Close Tabs to the Right") { actions.closeToTheRight(tab) }
            Divider()
            Button("Move Tab to New Window") { actions.moveToNewWindow(tab) }
            Button("Duplicate Tab") { actions.duplicate(tab) }
            if let splitRight = actions.splitRight, let splitDown = actions.splitDown {
                Divider()
                Button("Split Right") { splitRight(tab) }
                Button("Split Down") { splitDown(tab) }
            }
            Divider()
            Button("Reopen Closed Tab") { actions.reopenClosed() }.disabled(!actions.canReopen())
        }
    }
}

private struct TabActivityDot: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.vesperTheme) private var theme
    let status: TabActivityStatus
    @State private var pulsing = false

    private var color: Color {
        TabStripView.activityColor(for: status, theme: theme)
    }

    var body: some View {
        Circle()
            .fill(color)
            .frame(width: 6, height: 6)
            .scaleEffect(status == .running && pulsing && !reduceMotion ? 1.18 : 1.0)
            .opacity(status == .running && pulsing && !reduceMotion ? 0.55 : 1.0)
            .onAppear {
                guard status == .running, !reduceMotion else { return }
                withAnimation(.easeInOut(duration: 0.9).repeatForever(autoreverses: true)) {
                    pulsing = true
                }
            }
            .onChange(of: status) { _, next in
                if next == .running, !reduceMotion {
                    withAnimation(.easeInOut(duration: 0.9).repeatForever(autoreverses: true)) {
                        pulsing = true
                    }
                } else {
                    pulsing = false
                }
            }
    }
}

/// Reorders as the dragged tab enters another tab.
private struct TabDropDelegate: DropDelegate {
    let tab: WebContentController
    let model: TabsModel
    @Binding var dragging: ObjectIdentifier?
    let move: (Int, Int) -> Void

    func dropEntered(info: DropInfo) {
        guard let dragging, dragging != tab.id,
              let from = model.list.items.firstIndex(where: { $0.id == dragging }),
              let to = model.list.items.firstIndex(where: { $0 === tab }) else { return }
        withAnimation(.easeInOut(duration: 0.15)) { move(from, to) }
    }

    func dropUpdated(info: DropInfo) -> DropProposal? { DropProposal(operation: .move) }

    func performDrop(info: DropInfo) -> Bool {
        dragging = nil
        return true
    }
}

/// An invisible overlay that only takes middle-button clicks (everything else falls through to the
/// tab), which SwiftUI has no gesture for.
private struct MiddleClickCatcher: NSViewRepresentable {
    let onClick: () -> Void

    func makeNSView(context: Context) -> CatcherView {
        let view = CatcherView()
        view.onClick = onClick
        return view
    }

    func updateNSView(_ view: CatcherView, context: Context) { view.onClick = onClick }

    final class CatcherView: NSView {
        var onClick: (() -> Void)?

        override func hitTest(_ point: NSPoint) -> NSView? {
            switch NSApp.currentEvent?.type {
            case .otherMouseDown, .otherMouseUp: return super.hitTest(point)
            default: return nil
            }
        }

        override func otherMouseUp(with event: NSEvent) {
            if event.buttonNumber == 2 { onClick?() }
        }
    }
}
