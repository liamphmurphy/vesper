import AppKit
import VesperCore
import WebKit

/// Exposes a tab view controller's active `FindTarget` so `TabContainerController` can keep the
/// window find bar bound to the focused pane across single-tab and split-pane focus switches.
@MainActor
protocol FindTargetProviding: AnyObject {
    var findTarget: (any FindTarget)? { get }
}

extension WebContentController: FindTargetProviding {}

/// Allows `TabContainerController` to pause/resume scoped observations (e.g. SSE / `QueryStore`)
/// when a tab controller transitions between visible and hidden states.
@MainActor
protocol TabVisibilityNotifying: AnyObject {
    func setTabVisible(_ visible: Bool)
}

extension WebContentController: TabVisibilityNotifying {}

/// Holds the window's mounted tab view controllers in the split view's content item, plus the
/// floating find bar and optional binary split-pane tiling (2–4 panes).
///
/// Inactive tabs stay mounted and hidden (`isHidden = true`) up to a bounded MRU cap so switching
/// tabs avoids tearing down and rebuilding SwiftUI `NSHostingView` trees, while their edge Auto
/// Layout constraints are deactivated while hidden so split-view and window resizes never relayout
/// inactive tabs.
@MainActor
final class TabContainerController: NSViewController, NSSplitViewDelegate {
    static let defaultMaxMountedTabs = 12

    private(set) var current: NSViewController?
    private(set) var visibleControllers: [NSViewController] = []
    private(set) var isSplitActive = false

    private var mounted: [NSViewController] = []
    private var activeConstraints: [ObjectIdentifier: [NSLayoutConstraint]] = [:]
    private let maxMountedTabs: Int
    let findBar = FindBarViewController()

    /// Fired when the user clicks inside an unfocused tiled pane.
    var onFocusPane: ((UUID) -> Void)?
    /// Fired when the user drags a split divider between panes.
    var onRatioChange: ((UUID, Double) -> Void)?

    private var splitHostView: NSView?
    private var splitViewsById: [ObjectIdentifier: UUID] = [:]
    private var slotViewsByPaneId: [UUID: SplitPaneSlotView] = [:]
    private var activeSplitLayout: SplitPaneLayout<UUID>?
    private var clickMonitor: Any?
    private var isApplyingSplitPositions = false

    var mountedCount: Int { mounted.count }

    /// True while `controller` is currently shown on screen (active tab or any visible split pane).
    func isVisible(_ controller: NSViewController) -> Bool {
        visibleControllers.contains { $0 === controller }
    }

    init(maxMountedTabs: Int = defaultMaxMountedTabs) {
        self.maxMountedTabs = max(1, maxMountedTabs)
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError("not used") }

    override func loadView() {
        let root = NSView()
        root.wantsLayer = true
        view = root

        addChild(findBar)
        findBar.view.translatesAutoresizingMaskIntoConstraints = false
        findBar.view.isHidden = true
        root.addSubview(findBar.view)
        NSLayoutConstraint.activate([
            findBar.view.topAnchor.constraint(equalTo: root.safeAreaLayoutGuide.topAnchor, constant: 10),
            findBar.view.trailingAnchor.constraint(equalTo: root.trailingAnchor, constant: -14),
        ])
    }

    /// Single-pane fast path (also used when a split layout has 1 visible pane or is zoomed).
    func show(_ controller: NSViewController?) {
        if isSplitActive {
            tearDownSplitHost()
        }
        guard controller !== current || visibleControllers.count > 1 else { return }
        var frozen = Set<ObjectIdentifier>()
        for vc in visibleControllers where vc !== controller {
            freezeHidden(vc)
            frozen.insert(ObjectIdentifier(vc))
        }
        if let old = current, old !== controller, !frozen.contains(ObjectIdentifier(old)) {
            freezeHidden(old)
        }
        current = controller
        visibleControllers = controller.map { [$0] } ?? []
        guard let controller else {
            updateFindTarget(nil)
            return
        }
        updateFindTarget(resolveFindTarget(for: controller))
        if let existingIdx = mounted.firstIndex(where: { $0 === controller }) {
            mounted.remove(at: existingIdx)
            mounted.append(controller)
            pinVisible(controller)
            return
        }
        addChild(controller)
        attachSubviewIfNeeded(controller.view)
        pinVisible(controller)
        mounted.append(controller)
        evictOverflowTabsIfNeeded()
    }

    /// Renders a binary split-pane layout (1–4 panes). Falls back cleanly to the zero-overhead
    /// single-pane path when only 1 pane is visible (single pane or zoomed pane).
    func showSplitLayout(
        _ layout: SplitPaneLayout<UUID>,
        resolve: (UUID) -> NSViewController?
    ) {
        let panes = layout.visiblePanes
        if panes.count <= 1 {
            let single = panes.first.flatMap { resolve($0.content) }
            activeSplitLayout = nil
            show(single)
            return
        }

        _ = view
        let resolvedPanes: [(paneId: UUID, controller: NSViewController)] = panes.compactMap { pane in
            guard let vc = resolve(pane.content) else { return nil }
            return (pane.id, vc)
        }
        if resolvedPanes.count <= 1 {
            activeSplitLayout = nil
            show(resolvedPanes.first?.controller)
            return
        }

        let focusedController = resolvedPanes.first(where: { $0.paneId == layout.focusedPaneId })?.controller
            ?? resolvedPanes.first?.controller

        // Fast path: same split tree topology and pane controllers — only update focus rings!
        if isSplitActive,
           let prev = activeSplitLayout,
           Self.sameTopology(prev.root, layout.root),
           prev.zoomedPaneId == layout.zoomedPaneId {
            activeSplitLayout = layout
            current = focusedController
            updateFindTarget(resolveFindTarget(for: focusedController))
            updateFocusHighlights(focusedPaneId: layout.focusedPaneId)
            return
        }

        // Prepare mounted controllers and hide any tabs not part of this tiled view.
        let visibleSet = Set(resolvedPanes.map { ObjectIdentifier($0.controller) })
        for vc in mounted where !visibleSet.contains(ObjectIdentifier(vc)) {
            freezeHidden(vc)
        }
        for (_, vc) in resolvedPanes {
            if let existingIdx = mounted.firstIndex(where: { $0 === vc }) {
                mounted.remove(at: existingIdx)
                mounted.append(vc)
            } else {
                addChild(vc)
                mounted.append(vc)
            }
            let key = ObjectIdentifier(vc)
            if let constraints = activeConstraints.removeValue(forKey: key) {
                NSLayoutConstraint.deactivate(constraints)
            }
        }

        tearDownSplitHost(keepHiddenState: true)
        activeSplitLayout = layout
        isSplitActive = true
        current = focusedController
        updateFindTarget(resolveFindTarget(for: focusedController))
        visibleControllers = resolvedPanes.map(\.controller)

        let host = NSView()
        host.translatesAutoresizingMaskIntoConstraints = false
        host.wantsLayer = true
        if findBar.view.superview === view {
            view.addSubview(host, positioned: .below, relativeTo: findBar.view)
        } else {
            view.addSubview(host)
        }
        NSLayoutConstraint.activate([
            host.topAnchor.constraint(equalTo: view.topAnchor),
            host.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            host.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            host.bottomAnchor.constraint(equalTo: view.bottomAnchor),
        ])
        splitHostView = host

        if let rootView = buildSplitViewTree(node: layout.root, focusedPaneId: layout.focusedPaneId, resolve: resolve) {
            rootView.translatesAutoresizingMaskIntoConstraints = false
            host.addSubview(rootView)
            NSLayoutConstraint.activate([
                rootView.topAnchor.constraint(equalTo: host.topAnchor),
                rootView.leadingAnchor.constraint(equalTo: host.leadingAnchor),
                rootView.trailingAnchor.constraint(equalTo: host.trailingAnchor),
                rootView.bottomAnchor.constraint(equalTo: host.bottomAnchor),
            ])
        }

        for (_, vc) in resolvedPanes {
            vc.view.isHidden = false
            (vc as? any TabVisibilityNotifying)?.setTabVisible(true)
        }

        installClickMonitorIfNeeded()
        evictOverflowTabsIfNeeded()
        view.layoutSubtreeIfNeeded()
        applySplitRatios(node: layout.root)
    }

    /// Removes a closed or moved tab from this container so it can be torn down or re-hosted cleanly.
    func detach(_ controller: NSViewController) {
        if current === controller {
            current = nil
        }
        visibleControllers.removeAll { $0 === controller }
        mounted.removeAll { $0 === controller }
        unmount(controller)
    }

    func updateFindTarget(_ target: (any FindTarget)?) {
        if findBar.target !== target {
            if findBar.isVisible {
                findBar.dismiss(restoreFocus: false)
            }
            findBar.target = target
        }
    }

    private func resolveFindTarget(for controller: NSViewController?) -> (any FindTarget)? {
        if let provider = controller as? any FindTargetProviding {
            return provider.findTarget
        }
        return controller as? any FindTarget
    }

    func teardown() {
        removeClickMonitor()
        tearDownSplitHost(keepHiddenState: true)
        findBar.teardown()
        let all = mounted
        mounted.removeAll()
        visibleControllers.removeAll()
        current = nil
        for controller in all {
            unmount(controller)
        }
    }

    // MARK: Split-Pane Tree Building & Delegate

    private func buildSplitViewTree(
        node: SplitPaneNode<UUID>,
        focusedPaneId: UUID,
        resolve: (UUID) -> NSViewController?
    ) -> NSView? {
        switch node {
        case .leaf(let paneId, let tabId):
            guard let vc = resolve(tabId) else { return nil }
            let slot = SplitPaneSlotView(paneId: paneId)
            slot.setFocused(paneId == focusedPaneId)
            slotViewsByPaneId[paneId] = slot

            let child = vc.view
            child.removeFromSuperview()
            child.translatesAutoresizingMaskIntoConstraints = false
            child.isHidden = false
            slot.embed(child)
            return slot

        case .split(let splitId, let axis, _, let first, let second):
            guard let firstView = buildSplitViewTree(node: first, focusedPaneId: focusedPaneId, resolve: resolve),
                  let secondView = buildSplitViewTree(node: second, focusedPaneId: focusedPaneId, resolve: resolve)
            else {
                return buildSplitViewTree(node: first, focusedPaneId: focusedPaneId, resolve: resolve)
                    ?? buildSplitViewTree(node: second, focusedPaneId: focusedPaneId, resolve: resolve)
            }
            let splitView = NSSplitView()
            // AppKit: isVertical == true draws a vertical divider (side-by-side horizontal panes).
            splitView.isVertical = (axis == .horizontal)
            splitView.dividerStyle = .thin
            splitView.delegate = self
            splitView.translatesAutoresizingMaskIntoConstraints = false
            splitView.addArrangedSubview(firstView)
            splitView.addArrangedSubview(secondView)
            splitView.setHoldingPriority(.defaultLow, forSubviewAt: 0)
            splitView.setHoldingPriority(.defaultLow, forSubviewAt: 1)
            splitViewsById[ObjectIdentifier(splitView)] = splitId
            return splitView
        }
    }

    private func applySplitRatios(node: SplitPaneNode<UUID>) {
        isApplyingSplitPositions = true
        defer { isApplyingSplitPositions = false }
        applySplitRatiosRecursively(node: node, in: splitHostView)
    }

    private func applySplitRatiosRecursively(node: SplitPaneNode<UUID>, in container: NSView?) {
        guard case .split(let splitId, let axis, let ratio, let first, let second) = node else { return }
        guard let splitView = findSplitView(for: splitId, in: container) else { return }
        let total = axis == .horizontal ? splitView.bounds.width : splitView.bounds.height
        let usable = total - splitView.dividerThickness
        if usable > 40 {
            let pos = max(120, min(usable - 120, usable * CGFloat(ratio)))
            splitView.setPosition(pos, ofDividerAt: 0)
            splitView.layoutSubtreeIfNeeded()
        }
        applySplitRatiosRecursively(node: first, in: splitView.arrangedSubviews.first)
        applySplitRatiosRecursively(node: second, in: splitView.arrangedSubviews.last)
    }

    private func findSplitView(for splitId: UUID, in view: NSView?) -> NSSplitView? {
        guard let view else { return nil }
        if let sv = view as? NSSplitView, splitViewsById[ObjectIdentifier(sv)] == splitId {
            return sv
        }
        for sub in view.subviews {
            if let found = findSplitView(for: splitId, in: sub) {
                return found
            }
        }
        return nil
    }

    private func updateFocusHighlights(focusedPaneId: UUID) {
        for (paneId, slot) in slotViewsByPaneId {
            slot.setFocused(paneId == focusedPaneId)
        }
    }

    private func tearDownSplitHost(keepHiddenState: Bool = false) {
        removeClickMonitor()
        // Move mounted child views back onto `view` (hidden) before tearing down the split host,
        // preserving window attachment so SwiftUI NSHostingView trees don't rebuild.
        for slot in slotViewsByPaneId.values {
            if let embedded = slot.embeddedView {
                embedded.removeFromSuperview()
                attachSubviewIfNeeded(embedded)
                if !keepHiddenState {
                    embedded.isHidden = true
                }
            }
        }
        slotViewsByPaneId.removeAll()
        splitViewsById.removeAll()
        splitHostView?.removeFromSuperview()
        splitHostView = nil
        isSplitActive = false
    }

    private func installClickMonitorIfNeeded() {
        guard clickMonitor == nil else { return }
        clickMonitor = NSEvent.addLocalMonitorForEvents(matching: .leftMouseDown) { [weak self] event in
            guard let self, self.isSplitActive, let win = self.view.window, event.window === win else {
                return event
            }
            for (paneId, slot) in self.slotViewsByPaneId {
                let pt = slot.convert(event.locationInWindow, from: nil)
                if slot.bounds.contains(pt) {
                    if self.activeSplitLayout?.focusedPaneId != paneId {
                        self.onFocusPane?(paneId)
                    }
                    break
                }
            }
            return event
        }
    }

    private func removeClickMonitor() {
        if let clickMonitor {
            NSEvent.removeMonitor(clickMonitor)
            self.clickMonitor = nil
        }
    }

    private static func sameTopology(_ lhs: SplitPaneNode<UUID>, _ rhs: SplitPaneNode<UUID>) -> Bool {
        switch (lhs, rhs) {
        case (.leaf(let lid, let lc), .leaf(let rid, let rc)):
            return lid == rid && lc == rc
        case (.split(let lid, let la, _, let lf, let ls), .split(let rid, let ra, _, let rf, let rs)):
            return lid == rid && la == ra && sameTopology(lf, rf) && sameTopology(ls, rs)
        default:
            return false
        }
    }

    // MARK: NSSplitViewDelegate

    func splitView(_ splitView: NSSplitView, constrainMinCoordinate proposedMinimumPosition: CGFloat, ofSubviewAt dividerIndex: Int) -> CGFloat {
        max(proposedMinimumPosition, 160)
    }

    func splitView(_ splitView: NSSplitView, constrainMaxCoordinate proposedMaximumPosition: CGFloat, ofSubviewAt dividerIndex: Int) -> CGFloat {
        min(proposedMaximumPosition, max(160, proposedMaximumPosition - 160))
    }

    func splitViewDidResizeSubviews(_ notification: Notification) {
        guard !isApplyingSplitPositions,
              let splitView = notification.object as? NSSplitView,
              let splitId = splitViewsById[ObjectIdentifier(splitView)],
              let first = splitView.arrangedSubviews.first
        else { return }
        let total = (splitView.isVertical ? splitView.bounds.width : splitView.bounds.height) - splitView.dividerThickness
        guard total > 40 else { return }
        let firstSize = splitView.isVertical ? first.frame.width : first.frame.height
        let ratio = min(0.8, max(0.2, Double(firstSize / total)))
        onRatioChange?(splitId, ratio)
    }

    // MARK: Hidden Tab Cache

    private func evictOverflowTabsIfNeeded() {
        let visibleSet = Set(visibleControllers.map { ObjectIdentifier($0) })
        while mounted.count > maxMountedTabs {
            guard let victimIdx = mounted.firstIndex(where: { !visibleSet.contains(ObjectIdentifier($0)) }) else { break }
            let victim = mounted.remove(at: victimIdx)
            unmount(victim)
        }
    }

    private func unmount(_ controller: NSViewController) {
        let key = ObjectIdentifier(controller)
        if let constraints = activeConstraints.removeValue(forKey: key) {
            NSLayoutConstraint.deactivate(constraints)
        }
        if controller.isViewLoaded {
            if controller.view.superview != nil {
                controller.view.removeFromSuperview()
            }
            controller.view.isHidden = false
        }
        if controller.parent === self {
            controller.removeFromParent()
        }
    }

    /// Deactivates edge constraints on an inactive tab while keeping it in the view hierarchy so
    /// split-view and window resize animations skip laying out hidden SwiftUI hosting trees.
    private func freezeHidden(_ controller: NSViewController) {
        let key = ObjectIdentifier(controller)
        if let constraints = activeConstraints.removeValue(forKey: key) {
            NSLayoutConstraint.deactivate(constraints)
        }
        let child = controller.view
        if child.superview !== view {
            attachSubviewIfNeeded(child)
        }
        let frozenFrame = child.frame
        child.translatesAutoresizingMaskIntoConstraints = true
        child.autoresizingMask = []
        child.frame = frozenFrame
        child.isHidden = true
        (controller as? any TabVisibilityNotifying)?.setTabVisible(false)
    }

    /// Re-attaches edge constraints for the active tab so it tracks the container's current bounds.
    private func pinVisible(_ controller: NSViewController) {
        _ = view
        let child = controller.view
        attachSubviewIfNeeded(child)
        child.translatesAutoresizingMaskIntoConstraints = false
        let key = ObjectIdentifier(controller)
        if activeConstraints[key] == nil {
            let constraints = [
                child.topAnchor.constraint(equalTo: view.topAnchor),
                child.leadingAnchor.constraint(equalTo: view.leadingAnchor),
                child.trailingAnchor.constraint(equalTo: view.trailingAnchor),
                child.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            ]
            NSLayoutConstraint.activate(constraints)
            activeConstraints[key] = constraints
        }
        child.isHidden = false
        (controller as? any TabVisibilityNotifying)?.setTabVisible(true)
        view.needsLayout = true
    }

    private func attachSubviewIfNeeded(_ child: NSView) {
        _ = view
        guard child.superview !== view else { return }
        child.removeFromSuperview()
        if findBar.view.superview === view {
            view.addSubview(child, positioned: .below, relativeTo: findBar.view)
        } else {
            view.addSubview(child)
        }
    }
}

/// Hosts one tiled tab view inside a split pane with a crisp focus border ring.
@MainActor
private final class SplitPaneSlotView: NSView {
    let paneId: UUID
    private(set) weak var embeddedView: NSView?
    private let focusBorder = NSView()
    private var isFocused = false

    init(paneId: UUID) {
        self.paneId = paneId
        super.init(frame: .zero)
        wantsLayer = true
        focusBorder.wantsLayer = true
        focusBorder.translatesAutoresizingMaskIntoConstraints = false
        addSubview(focusBorder)
        NSLayoutConstraint.activate([
            focusBorder.topAnchor.constraint(equalTo: topAnchor),
            focusBorder.leadingAnchor.constraint(equalTo: leadingAnchor),
            focusBorder.trailingAnchor.constraint(equalTo: trailingAnchor),
            focusBorder.bottomAnchor.constraint(equalTo: bottomAnchor),
        ])
    }

    required init?(coder: NSCoder) { fatalError("not used") }

    func embed(_ child: NSView) {
        embeddedView = child
        addSubview(child, positioned: .below, relativeTo: focusBorder)
        NSLayoutConstraint.activate([
            child.topAnchor.constraint(equalTo: topAnchor),
            child.leadingAnchor.constraint(equalTo: leadingAnchor),
            child.trailingAnchor.constraint(equalTo: trailingAnchor),
            child.bottomAnchor.constraint(equalTo: bottomAnchor),
        ])
    }

    func setFocused(_ focused: Bool) {
        isFocused = focused
        updateBorderColor()
    }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        updateBorderColor()
    }

    private func updateBorderColor() {
        guard let layer = focusBorder.layer else { return }
        layer.borderWidth = isFocused ? 1.5 : 0
        layer.borderColor = isFocused
            ? NSColor.controlAccentColor.withAlphaComponent(0.65).cgColor
            : NSColor.clear.cgColor
    }

    override func hitTest(_ point: NSPoint) -> NSView? {
        // Let clicks pass straight through the focusBorder overlay to the embedded view.
        if let hit = super.hitTest(point), hit === focusBorder {
            return embeddedView?.hitTest(convert(point, to: embeddedView))
        }
        return super.hitTest(point)
    }
}
