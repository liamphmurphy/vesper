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
    let toolbar: ToolbarController?
    private var rail: RailBarView?
    /// What the rail last showed. The tracked read re-fires on any change to the active tab's
    /// state (a chat publishes its chrome on every turn event), mostly with an identical rail.
    private var appliedRail: (model: RailModel?, theme: ThemeTokens?)?
    private var railWidth: NSLayoutConstraint?
    private var splitTrailing: NSLayoutConstraint?
    private var toastHost: ToastHostingView?
    private var toastHideTask: Task<Void, Never>?
    private var connectingHost: NSHostingView<ConnectingPillView>?
    private var pillModel = FloatingStatusPillModel()
    private var pillReadyTask: Task<Void, Never>?
    private var perfHUD: PerfHUDView?

    static let toastExitGraceMs = 340
    var isToastHostHidden: Bool { toastHost?.isHidden ?? true }
    var toastHostView: NSView? { toastHost }

    var onToggleSidebar: ((Any?) -> Void)?
    var onToggleInspector: ((Any?) -> Void)?
    var canToggleSidebar: (() -> Bool)?
    var canToggleInspector: (() -> Bool)?

    init(split: NSSplitViewController, toolbar: ToolbarController? = nil) {
        self.toolbar = toolbar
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
        if let toolbar {
            toolbar.install(in: root, contentLeading: split.splitViewItems[1].viewController.view.leadingAnchor)
        }

        NSLayoutConstraint.activate([
            split.view.topAnchor.constraint(equalTo: toolbar?.view?.bottomAnchor ?? root.topAnchor),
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
        openExternal: @escaping (URL) -> Void = { NSWorkspace.shared.open($0) },
        services: @escaping () -> SystemServices?
    ) {
        precondition(rail == nil)
        let bar = RailBarView(send: send, openExternal: openExternal, services: services)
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
            self.pillModel.theme = theme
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

    /// Installs a quiet floating status pill for cold-start connecting and first-run sandbox
    /// image downloads (downloading, verifying, warming, error, and brief ready confirmation).
    func installConnectingPill(app: AppModel) {
        precondition(connectingHost == nil)
        let model = pillModel
        let host = NSHostingView(rootView: ConnectingPillView(app: app, model: model))
        host.translatesAutoresizingMaskIntoConstraints = false
        host.sizingOptions = [.intrinsicContentSize]
        host.isHidden = true
        connectingHost = host
        if isViewLoaded {
            attachConnectingPill(host, to: view)
        }
        track({ [weak app, weak model] () -> (Bool, SandboxPrepState?, Bool) in
            guard let app, let model else { return (false, nil, false) }
            let connecting = app.connection == nil && app.system.store.hasSnapshotData
            let prep = app.isUsingRemoteProfile ? nil : app.stack?.sandboxPrep
            return (connecting, prep, model.justFinished)
        }) { [weak self, weak host] connecting, prep, justFinished in
            guard let self else { return }
            let model = self.pillModel
            if let stage = prep?.stage, stage == .downloading || stage == .verifying {
                model.sawDownload = true
                if model.justFinished { model.justFinished = false }
                self.pillReadyTask?.cancel()
                self.pillReadyTask = nil
            } else if prep == nil && model.sawDownload {
                model.sawDownload = false
                model.expanded = false
                model.justFinished = true
                self.pillReadyTask?.cancel()
                self.pillReadyTask = Task { @MainActor [weak self] in
                    try? await Task.sleep(for: .seconds(3))
                    guard !Task.isCancelled else { return }
                    self?.pillModel.justFinished = false
                }
            } else if prep?.stage == .failed {
                model.justFinished = false
                self.pillReadyTask?.cancel()
                self.pillReadyTask = nil
            }
            let showPrep = prep.map { $0.stage != .warming || model.sawDownload } ?? false
            let visible = connecting || showPrep || justFinished || model.justFinished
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
            bar.topAnchor.constraint(equalTo: split.view.topAnchor),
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
            hud.topAnchor.constraint(equalTo: split.view.safeAreaLayoutGuide.topAnchor, constant: 10),
            hud.trailingAnchor.constraint(equalTo: split.view.trailingAnchor, constant: -12),
        ])
    }

    private func attachConnectingPill(_ host: NSView, to root: NSView) {
        root.addSubview(host, positioned: .above, relativeTo: nil)
        NSLayoutConstraint.activate([
            host.topAnchor.constraint(equalTo: split.view.safeAreaLayoutGuide.topAnchor, constant: 10),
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

@MainActor
@Observable
private final class FloatingStatusPillModel {
    var sawDownload = false
    var justFinished = false
    var expanded = false
    var theme: ThemeTokens?
}

private struct ConnectingPillView: View {
    let app: AppModel
    let model: FloatingStatusPillModel

    var body: some View {
        let theme = model.theme ?? app.effectiveTheme()
        let p = theme.palette
        let prep = app.isUsingRemoteProfile ? nil : app.stack?.sandboxPrep
        Group {
            if model.justFinished && prep == nil {
                let doneColor = theme.swiftUIColor("state-done", fallback: .green)
                HStack(spacing: 7) {
                    Image(systemName: "checkmark.circle.fill")
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(doneColor)
                    Text("Sandbox ready — runs are unlocked")
                        .font(.system(size: 11.5, weight: .semibold))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                }
                .padding(.horizontal, 13).padding(.vertical, 6)
                .background(.regularMaterial, in: Capsule())
                .overlay(Capsule().stroke(doneColor.opacity(0.35), lineWidth: 0.9))
                .shadow(color: .black.opacity(0.14), radius: 10, y: 3)
                .allowsHitTesting(false)
            } else if let prep, prep.stage != .warming || model.sawDownload {
                sandboxPill(prep, theme: theme)
            } else {
                let subtitle = app.isUsingRemoteProfile ? "Connecting…" : (app.stack?.health.title ?? "Connecting…")
                HStack(spacing: 7) {
                    ProgressView().controlSize(.mini)
                    Text(subtitle.isEmpty ? "Connecting…" : subtitle)
                        .font(.system(size: 11.5, weight: .medium))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                }
                .padding(.horizontal, 12).padding(.vertical, 6)
                .background(.regularMaterial, in: Capsule())
                .overlay(Capsule().stroke(p.border, lineWidth: 0.75))
                .shadow(color: .black.opacity(0.12), radius: 8, y: 2)
                .allowsHitTesting(false)
            }
        }
        .environment(\.vesperTheme, theme)
    }

    private func sandboxPill(_ prep: SandboxPrepState, theme: ThemeTokens) -> some View {
        let p = theme.palette
        let errorColor = theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        let detail = prep.stage == .downloading
            ? [prep.bytesSummary, prep.etaText].compactMap { $0 }.joined(separator: " · ")
            : ""
        return VStack(spacing: 6) {
            Button { withAnimation(.easeOut(duration: 0.16)) { model.expanded.toggle() } } label: {
                ZStack(alignment: .bottom) {
                    HStack(spacing: 8) {
                        if prep.stage == .failed {
                            Image(systemName: "exclamationmark.triangle.fill")
                                .font(.system(size: 11.5))
                                .foregroundStyle(errorColor)
                        } else {
                            ProgressView().controlSize(.mini)
                        }
                        Text(prep.pillHeadline)
                            .font(.system(size: 11.5, weight: .semibold))
                            .foregroundStyle(p.text)
                            .lineLimit(1)
                        if let pct = prep.percentInt, prep.stage == .downloading {
                            Text("·").foregroundStyle(p.tertiaryText)
                            Text("\(pct)%")
                                .font(.system(size: 11.5, weight: .semibold, design: .monospaced))
                                .monospacedDigit()
                                .foregroundStyle(p.accent)
                        }
                        if !detail.isEmpty {
                            Text(detail)
                                .font(.system(size: 11, design: .monospaced))
                                .monospacedDigit()
                                .foregroundStyle(p.secondaryText)
                                .lineLimit(1)
                        }
                        Image(systemName: model.expanded ? "chevron.up" : "chevron.down")
                            .font(.system(size: 9.5, weight: .semibold))
                            .foregroundStyle(p.tertiaryText)
                    }
                    .padding(.horizontal, 13).padding(.vertical, 7)

                    if let fraction = prep.fraction, prep.stage == .downloading || prep.stage == .verifying {
                        GeometryReader { geo in
                            ZStack(alignment: .leading) {
                                Rectangle().fill(p.hover)
                                Rectangle().fill(p.accent)
                                    .frame(width: max(0, geo.size.width * min(1, max(0, fraction))))
                            }
                        }.frame(height: 2)
                    }
                }
                .background(.regularMaterial, in: Capsule()).clipShape(Capsule())
                .overlay(Capsule().stroke(prep.stage == .failed ? errorColor.opacity(0.4) : p.border, lineWidth: 0.8))
                .shadow(color: .black.opacity(0.18), radius: 10, y: 3)
            }
            .buttonStyle(.plain)

            if model.expanded { sandboxDetailPopover(prep, theme: theme) }
        }
    }

    private func sandboxDetailPopover(_ prep: SandboxPrepState, theme: ThemeTokens) -> some View {
        let p = theme.palette
        return VStack(alignment: .leading, spacing: 8) {
            if prep.stage == .failed {
                Text(prep.errorDetail ?? "The sandbox image couldn't be downloaded.")
                    .font(.system(size: 11.5))
                    .foregroundStyle(p.secondaryText)
                    .fixedSize(horizontal: false, vertical: true)
            } else {
                HStack(spacing: 10) {
                    stageChip("Download", done: prep.stage != .downloading, active: prep.stage == .downloading, theme: theme)
                    stageChip("Verify SHA-256", done: prep.stage == .warming, active: prep.stage == .verifying, theme: theme)
                    stageChip("Warm VM", done: false, active: prep.stage == .warming, theme: theme)
                }
                Text(prep.rateText.map { "Transfer rate \($0) · One-time setup per release, resumes automatically." }
                     ?? "One-time setup per release. Safe to quit — downloads resume automatically.")
                    .font(.system(size: 11))
                    .foregroundStyle(p.secondaryText)
            }
            HStack(spacing: 8) {
                Spacer(minLength: 0)
                if prep.stage == .failed { Button("Restart Stack") { app.actions.restartStack() }.controlSize(.small) }
                Button("Show Logs…") { app.actions.showLogs() }.controlSize(.small)
            }
        }
        .padding(11).frame(width: 340, alignment: .leading)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).stroke(p.border, lineWidth: 0.8))
        .shadow(color: .black.opacity(0.22), radius: 14, y: 5)
    }

    private func stageChip(_ label: String, done: Bool, active: Bool, theme: ThemeTokens) -> some View {
        let p = theme.palette
        let doneColor = theme.swiftUIColor("state-done", fallback: .green)
        return HStack(spacing: 4) {
            Image(systemName: done ? "checkmark.circle.fill" : (active ? "circle.inset.filled" : "circle"))
                .font(.system(size: 10, weight: .semibold))
                .foregroundStyle(done ? doneColor : (active ? p.accent : p.secondaryText))
            Text(label)
                .font(.system(size: 11, weight: active ? .semibold : .regular))
                .foregroundStyle(active || done ? p.text : p.secondaryText)
        }
    }
}
