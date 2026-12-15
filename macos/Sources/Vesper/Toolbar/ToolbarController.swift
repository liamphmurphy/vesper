import AppKit
import SwiftUI
import VesperCore

/// One flat row in the full-size content view. The split view positions the sidebar toggle;
/// the rest of the row stays independent of the inspector and right rail.
@MainActor
final class ToolbarController {
    static let height: CGFloat = 52
    static let collapsedWidth: CGFloat = 136

    private weak var owner: MainWindowController?
    private(set) weak var view: NSView?
    private(set) weak var sidebarView: NSView?
    let tabs: TabsModel
    let actions: TabStripActions

    init(owner: MainWindowController) {
        self.owner = owner
        tabs = owner.tabs
        actions = TabStripActions(
            select: { [weak owner] in owner?.selectTab($0) },
            close: { [weak owner] in owner?.closeTab($0) },
            newTab: { [weak owner] in owner?.app.openNewTab(from: owner?.window) },
            closeOthers: { [weak owner] in owner?.closeOtherTabs(than: $0) },
            closeToTheRight: { [weak owner] in owner?.closeTabsToTheRight(of: $0) },
            moveToNewWindow: { [weak owner] tab in if let owner { owner.app.moveTabToNewWindow(tab, from: owner) } },
            duplicate: { [weak owner] tab in if let owner { owner.app.duplicateTab(tab, in: owner) } },
            reopenClosed: { [weak owner] in owner?.app.reopenClosedTab(nextTo: owner?.window) },
            canReopen: { [weak owner] in owner?.app.canReopenClosedTab ?? false },
            move: { [weak owner] in owner?.moveTab(from: $0, to: $1) },
            splitRight: { [weak owner] tab in owner?.splitFromTabMenu(tab, axis: .horizontal) },
            splitDown: { [weak owner] tab in owner?.splitFromTabMenu(tab, axis: .vertical) })
    }

    var theme: ThemeTokens { tabs.list.active?.state.theme ?? ThemeTokens(mode: .dark) }
    var compact: Bool { owner?.app.settings.settings.tabs.layout == .compact }
    var canGoBack: Bool { tabs.list.active?.state.canGoBack == true }
    var canGoForward: Bool { tabs.list.active?.state.canGoForward == true }
    var hasPage: Bool { tabs.list.active?.kind == .vesper }
    var titleMenu: [MenuItem] { tabs.list.active?.state.titleMenu ?? [] }
    var pageItems: [ShellToolbarItem] {
        let items = tabs.list.active?.state.toolbarItems ?? []
        return items.filter { $0.placement == .leading } + items.filter { $0.placement != .leading }
    }

    func goBack() { tabs.list.active?.goBack() }
    func goForward() { tabs.list.active?.goForward() }
    func toggleSidebar() { owner?.split.toggleSidebar(nil) }
    func search() { owner?.openCommandPalette(nil) }
    func toggleInspector() { owner?.toggleInspector(nil) }

    func performTitleAction(_ id: String) {
        owner?.send(.titleAction(menuItemId: id))
    }

    func perform(_ item: ShellToolbarItem, choice: String? = nil) {
        guard item.disabled != true else { return }
        owner?.send(.toolbarAction(itemId: item.id, menuItemId: choice))
    }

    func install(in root: NSView, contentLeading: NSLayoutXAxisAnchor) {
        let bar = NSView()
        view = bar
        bar.translatesAutoresizingMaskIntoConstraints = false
        bar.setAccessibilityRole(.toolbar)
        bar.setAccessibilityLabel("Window toolbar")
        root.addSubview(bar)

        func host<Content: View>(_ content: Content) -> NSView {
            let host = NSHostingView(rootView: content)
            host.sizingOptions = []
            host.safeAreaRegions = []
            host.translatesAutoresizingMaskIntoConstraints = false
            bar.addSubview(host)
            NSLayoutConstraint.activate([
                host.topAnchor.constraint(equalTo: bar.topAnchor),
                host.bottomAnchor.constraint(equalTo: bar.bottomAnchor),
            ])
            return host
        }
        let sidebar = host(SidebarToggle(toolbar: self))
        sidebarView = sidebar
        let controls = host(WindowControls(toolbar: self))
        // Follow the divider during live resize without imposing a minimum on the sidebar.
        // When collapsed, leave the native traffic lights and a drag region unobstructed.
        let trackDivider = sidebar.trailingAnchor.constraint(equalTo: contentLeading)
        trackDivider.priority = .defaultLow
        NSLayoutConstraint.activate([
            bar.topAnchor.constraint(equalTo: root.topAnchor),
            bar.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            bar.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            bar.heightAnchor.constraint(equalToConstant: Self.height),
            sidebar.leadingAnchor.constraint(equalTo: bar.leadingAnchor),
            sidebar.widthAnchor.constraint(greaterThanOrEqualToConstant: Self.collapsedWidth),
            trackDivider,
            controls.leadingAnchor.constraint(equalTo: sidebar.trailingAnchor),
            controls.trailingAnchor.constraint(equalTo: bar.trailingAnchor),
        ])
    }
}

private struct SidebarToggle: View {
    let toolbar: ToolbarController

    var body: some View {
        let theme = toolbar.theme
        BarButton("Toggle Sidebar", symbol: "sidebar.left", hint: "⌃⌘S", action: toolbar.toggleSidebar)
            .padding(.trailing, 12)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .trailing)
            .overlay(alignment: .trailing) { Rectangle().fill(theme.palette.border).frame(width: 1) }
            .background { BarBackground() }
            .environment(\.vesperTheme, theme)
    }
}

private struct WindowControls: View {
    let toolbar: ToolbarController

    var body: some View {
        let theme = toolbar.theme
        HStack(spacing: 0) {
            BarButton("Back", symbol: "chevron.left", hint: "⌘[", enabled: toolbar.canGoBack, action: toolbar.goBack)
            BarButton("Forward", symbol: "chevron.right", hint: "⌘]", enabled: toolbar.canGoForward, action: toolbar.goForward)
            separator.padding(.leading, 4).padding(.trailing, 12)

            TabStripView(model: toolbar.tabs, actions: toolbar.actions, compact: toolbar.compact)
                .frame(minWidth: 144, maxWidth: .infinity, alignment: .leading)
            if !toolbar.pageItems.isEmpty || !toolbar.titleMenu.isEmpty {
                PageActions(toolbar: toolbar)
                    .layoutPriority(1)
                    .padding(.horizontal, 4)
            }
            BarButton("Search", symbol: "magnifyingglass", hint: "⌘K", enabled: toolbar.hasPage, action: toolbar.search)
            separator.padding(.leading, 12).padding(.trailing, 10)
            BarButton("Toggle Inspector", symbol: "sidebar.right", hint: "⌘\\", enabled: toolbar.hasPage, action: toolbar.toggleInspector)
        }
        .padding(.horizontal, 8)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background { BarBackground() }
        .environment(\.vesperTheme, theme)
    }

    private var separator: some View {
        Rectangle().fill(toolbar.theme.palette.border).frame(width: 1, height: 22)
    }
}

/// Only the exposed background drags the window. Buttons and draggable tabs handle their own events.
private struct BarBackground: View {
    @Environment(\.vesperTheme) private var theme

    var body: some View {
        theme.palette.surface
            .contentShape(Rectangle())
            .gesture(WindowDragGesture())
    }
}

private struct BarButton: View {
    @Environment(\.vesperTheme) private var theme
    let title: String
    let symbol: String
    let hint: String
    let enabled: Bool
    let action: () -> Void

    init(_ title: String, symbol: String, hint: String, enabled: Bool = true, action: @escaping () -> Void) {
        self.title = title
        self.symbol = symbol
        self.hint = hint
        self.enabled = enabled
        self.action = action
    }

    var body: some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: 15, weight: .medium))
                .foregroundStyle(theme.palette.text.opacity(enabled ? 0.86 : 0.42))
                .frame(width: 32, height: 32)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .hoverTooltip(title, hint: hint, highlightHover: enabled, cornerRadius: 6)
    }
}

/// Keep every page command reachable when the toolbar is narrow. Both presentations dispatch
/// the same IDs to the focused page, including nested menu choices and the title's own menu.
private struct PageActions: View {
    let toolbar: ToolbarController
    @Environment(\.vesperTheme) private var theme

    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 3) {
                if !toolbar.titleMenu.isEmpty {
                    Menu { titleActions } label: { Image(systemName: "ellipsis").frame(width: 28, height: 30) }
                        .menuStyle(.borderlessButton)
                        .menuIndicator(.hidden)
                        .hoverTooltip("Title Actions", highlightHover: true)
                }
                ForEach(toolbar.pageItems) { item in
                    control(item, inMenu: false)
                        .hoverTooltip(item.label, highlightHover: item.disabled != true)
                }
            }
            .fixedSize()
            Menu {
                if !toolbar.titleMenu.isEmpty {
                    titleActions
                    Divider()
                }
                ForEach(toolbar.pageItems) { item in control(item, inMenu: true) }
            } label: {
                Image(systemName: "ellipsis").frame(width: 28, height: 30)
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .fixedSize()
            .hoverTooltip("Page Actions", highlightHover: true)
        }
        .foregroundStyle(theme.palette.text)
    }

    private var titleActions: some View {
        MenuItems(items: toolbar.titleMenu, onChoose: toolbar.performTitleAction)
    }

    private func control(_ item: ShellToolbarItem, inMenu: Bool) -> some View {
        Group {
            if item.kind == .menu {
                Menu {
                    MenuItems(items: item.menu ?? []) { toolbar.perform(item, choice: $0) }
                } label: {
                    label(item, inMenu: inMenu)
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
            } else {
                Button { toolbar.perform(item) } label: {
                    label(item, inMenu: inMenu)
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(item.on == true ? .isSelected : [])
            }
        }
        .disabled(item.disabled == true)
        .accessibilityLabel(item.label)
    }

    @ViewBuilder private func label(_ item: ShellToolbarItem, inMenu: Bool) -> some View {
        if inMenu {
            if item.on == true { Label(item.label, systemImage: "checkmark") } else { Text(item.label) }
        } else {
            HStack(spacing: 5) {
                if let avatar = item.avatar {
                    AvatarView(avatar: avatar)
                } else if item.icon != nil || item.showsLabel != true {
                    Image(systemName: SidebarIcons.symbolName(item.icon ?? "dots"))
                }
                if item.showsLabel == true {
                    Text(item.label).lineLimit(1)
                    if item.kind == .menu { Image(systemName: "chevron.down").font(.caption2) }
                }
            }
            .font(theme.scaledFont(size: 12, weight: .medium))
            .foregroundStyle(item.accent == true ? theme.palette.accent : theme.palette.text)
            .padding(.horizontal, 7)
            .frame(minWidth: 28, minHeight: 30)
            .background(RoundedRectangle(cornerRadius: 6).fill(item.on == true ? theme.palette.selected : .clear))
            .contentShape(Rectangle())
        }
    }
}
