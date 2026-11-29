import AppKit
import SwiftUI
import VesperCore

/// Window root controller: hosts the 3-pane `NSSplitViewController` (`Sidebar | Content | Inspector`)
/// beside the stationary 44pt native `RailBarView` at the trailing edge, plus the window-level
/// toast HUD along the bottom edge. Keeping the rail outside the split view ensures opening or
/// closing the native inspector never shifts the rail buttons away from the pointer.
@MainActor
final class WindowRootController: NSViewController, NSUserInterfaceValidations {
    let split: NSSplitViewController
    private var rail: RailBarView?
    /// What the rail last showed. The tracked read re-fires on any change to the active tab's
    /// state (a chat publishes its chrome on every turn event), mostly with an identical rail.
    private var appliedRail: (model: RailModel?, theme: ThemeTokens?)?
    private var railWidth: NSLayoutConstraint?
    private var splitTrailing: NSLayoutConstraint?
    private var toastHost: ToastHostingView?
    private var toastHideTask: Task<Void, Never>?
    private var connectingHost: NSHostingView<ConnectingPillView>?
    private var perfHUD: PerfHUDView?

    static let toastExitGraceMs = 340
    var isToastHostHidden: Bool { toastHost?.isHidden ?? true }
    var toastHostView: NSView? { toastHost }

    var onToggleSidebar: ((Any?) -> Void)?
    var onToggleInspector: ((Any?) -> Void)?
    var canToggleSidebar: (() -> Bool)?
    var canToggleInspector: (() -> Bool)?

    init(split: NSSplitViewController) {
        self.split = split
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError("not used") }

    override func loadView() {
        let root = NSView()
        view = root
        addChild(split)
        split.view.translatesAutoresizingMaskIntoConstraints = false
        root.addSubview(split.view)

        NSLayoutConstraint.activate([
            split.view.topAnchor.constraint(equalTo: root.topAnchor),
            split.view.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            split.view.bottomAnchor.constraint(equalTo: root.bottomAnchor),
        ])

        if let rail {
            attachRail(rail, to: root)
        } else {
            let trailing = split.view.trailingAnchor.constraint(equalTo: root.trailingAnchor)
            trailing.isActive = true
            splitTrailing = trailing
        }

        if let toastHost {
            attachToasts(toastHost, to: root)
        }

        if let perfHUD {
            attachPerfHUD(perfHUD, to: root)
        }

        if let connectingHost {
            attachConnectingPill(connectingHost, to: root)
        }
    }

    /// Installs the stationary trailing rail and binds its width and items to the active tab.
    func installRail(
        tabs: TabsModel,
        isInspectorPoppedOut: @escaping () -> Bool = { false },
        send: @escaping (NativeCommand) -> Void,
        services: @escaping () -> SystemServices?
    ) {
        precondition(rail == nil)
        let bar = RailBarView(send: send, services: services)
        bar.translatesAutoresizingMaskIntoConstraints = false
        bar.isHidden = true
        rail = bar
        if isViewLoaded {
            attachRail(bar, to: view)
        }
        track({ [weak tabs] () -> (RailModel?, ThemeTokens?) in
            let poppedOut = isInspectorPoppedOut()
            let active = tabs?.list.active
            if active?.state.railHidden == true { return (nil, active?.state.theme) }
            return (services()?.nativeRail.model(for: active, poppedOut: poppedOut), active?.state.theme)
        }) { [weak self] model, theme in
            guard let self else { return }
            if let applied = self.appliedRail, applied.model == model, applied.theme == theme { return }
            self.appliedRail = (model, theme)
            self.railWidth?.constant = model == nil ? 0 : RailBarView.width
            self.rail?.apply(model, theme: theme)
        }
    }

    /// Installs the window-level Liquid Glass toast stack centered near the bottom edge.
    /// Delays hiding the host after the last toast leaves so SwiftUI's slide/fade exit completes
    /// while `ToastHostingView.hitTest` lets clicks pass straight through immediately.
    func installToasts(store: ToastStore, exitGraceMs: Int = WindowRootController.toastExitGraceMs) {
        precondition(toastHost == nil)
        let host = ToastHostingView(store: store)
        host.translatesAutoresizingMaskIntoConstraints = false
        host.sizingOptions = [.intrinsicContentSize]
        host.isHidden = true
        toastHost = host
        if isViewLoaded {
            attachToasts(host, to: view)
        }
        track({ [weak store] in store?.toasts.isEmpty ?? true }) { [weak self, weak store, weak host] isEmpty in
            guard let self, let host else { return }
            self.toastHideTask?.cancel()
            self.toastHideTask = nil
            if !isEmpty {
                host.isHidden = false
                return
            }
            if host.isHidden { return }
            if exitGraceMs <= 0 || NSWorkspace.shared.accessibilityDisplayShouldReduceMotion {
                host.isHidden = true
                return
            }
            self.toastHideTask = Task { @MainActor [weak host, weak store] in
                try? await Task.sleep(for: .milliseconds(exitGraceMs))
                guard !Task.isCancelled, let host else { return }
                if store?.toasts.isEmpty ?? true {
                    host.isHidden = true
                }
            }
        }
    }

    /// Installs the opt-in Performance HUD pill (`VESPER_PERF_HUD=1` or View ▸ Show Performance HUD)
    /// pinned to the top-trailing corner of the split area. Completely inactive when disabled.
    func installPerfHUD(settings: PerfHUDSettings = .shared) {
        precondition(perfHUD == nil)
        let hud = PerfHUDView()
        hud.translatesAutoresizingMaskIntoConstraints = false
        perfHUD = hud
        if isViewLoaded {
            attachPerfHUD(hud, to: view)
        }
        track({ [weak settings] in settings?.isEnabled ?? false }) { [weak hud] enabled in
            hud?.isEnabled = enabled
        }
    }

    /// Installs a quiet floating "Connecting…" indicator shown only when the window painted
    /// immediately from the local SQLite snapshot cache while the embedded stack is still booting.
    func installConnectingPill(app: AppModel) {
        precondition(connectingHost == nil)
        let host = NSHostingView(rootView: ConnectingPillView(app: app))
        host.translatesAutoresizingMaskIntoConstraints = false
        host.sizingOptions = [.intrinsicContentSize]
        host.isHidden = true
        connectingHost = host
        if isViewLoaded {
            attachConnectingPill(host, to: view)
        }
        track({ [weak app] in
            guard let app else { return false }
            return app.connection == nil && app.system.store.hasSnapshotData
        }) { [weak host] visible in
            host?.isHidden = !visible
        }
    }

    func teardownPerfHUD() {
        perfHUD?.teardown()
    }

    private func attachRail(_ bar: RailBarView, to root: NSView) {
        splitTrailing?.isActive = false
        splitTrailing = nil
        if let toastHost, toastHost.superview === root {
            root.addSubview(bar, positioned: .below, relativeTo: toastHost)
        } else {
            root.addSubview(bar)
        }
        let width = bar.widthAnchor.constraint(equalToConstant: 0)
        railWidth = width
        let trailing = split.view.trailingAnchor.constraint(equalTo: bar.leadingAnchor)
        splitTrailing = trailing
        NSLayoutConstraint.activate([
            bar.topAnchor.constraint(equalTo: root.topAnchor),
            bar.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            bar.bottomAnchor.constraint(equalTo: root.bottomAnchor),
            width,
            trailing,
        ])
    }

    private func attachToasts(_ host: ToastHostingView, to root: NSView) {
        root.addSubview(host, positioned: .above, relativeTo: nil)
        NSLayoutConstraint.activate([
            host.centerXAnchor.constraint(equalTo: root.centerXAnchor),
            host.bottomAnchor.constraint(equalTo: root.bottomAnchor, constant: -20),
            host.widthAnchor.constraint(lessThanOrEqualToConstant: 440),
        ])
    }

    private func attachPerfHUD(_ hud: PerfHUDView, to root: NSView) {
        root.addSubview(hud, positioned: .above, relativeTo: nil)
        NSLayoutConstraint.activate([
            hud.topAnchor.constraint(equalTo: root.safeAreaLayoutGuide.topAnchor, constant: 10),
            hud.trailingAnchor.constraint(equalTo: split.view.trailingAnchor, constant: -12),
        ])
    }

    private func attachConnectingPill(_ host: NSView, to root: NSView) {
        root.addSubview(host, positioned: .above, relativeTo: nil)
        NSLayoutConstraint.activate([
            host.topAnchor.constraint(equalTo: root.safeAreaLayoutGuide.topAnchor, constant: 10),
            host.centerXAnchor.constraint(equalTo: split.view.centerXAnchor),
        ])
    }

    @objc func toggleSidebar(_ sender: Any?) {
        onToggleSidebar?(sender)
    }

    @objc func toggleInspector(_ sender: Any?) {
        onToggleInspector?(sender)
    }

    func validateUserInterfaceItem(_ item: any NSValidatedUserInterfaceItem) -> Bool {
        switch item.action {
        case #selector(toggleSidebar(_:)):
            return canToggleSidebar?() ?? false
        case #selector(toggleInspector(_:)):
            return canToggleInspector?() ?? false
        default:
            return true
        }
    }
}

private struct ConnectingPillView: View {
    let app: AppModel

    var body: some View {
        let subtitle = app.stack?.health.title ?? "Connecting…"
        HStack(spacing: 7) {
            ProgressView()
                .controlSize(.mini)
            Text(subtitle.isEmpty ? "Connecting…" : subtitle)
                .font(.system(size: 11.5, weight: .medium))
                .foregroundStyle(.secondary)
                .lineLimit(1)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(.regularMaterial, in: Capsule())
        .overlay(Capsule().stroke(Color.primary.opacity(0.1), lineWidth: 0.75))
        .shadow(color: .black.opacity(0.12), radius: 8, y: 2)
        .allowsHitTesting(false)
    }
}
